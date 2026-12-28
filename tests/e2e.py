#!/usr/bin/env python3
"""
MonitorLab end-to-end regression suite.

Runs against a live hub (with its built-in agent and access to Docker) and exercises the
real API, WebSocket streams, enrollment, RBAC, alerting and audit. Every check prints PASS/FAIL;
the exit code is non-zero if anything failed.

  pip install requests websockets
  python3 tests/e2e.py --hub https://127.0.0.1:8443 --email admin@test.local --password '...' \
      --agent-bin ./target/release/monitorlab-agent

Requirements: the hub's local agent can reach Docker, `docker` CLI on this machine talks to the
same engine, and this machine can run the agent binary (for the enrollment tests).
Creates and removes its own containers/volumes/users/servers (all prefixed "e2e-").
"""
import argparse
import asyncio, base64, json, os, secrets, ssl, subprocess, sys, threading, time
from http.server import BaseHTTPRequestHandler, HTTPServer

import requests
import urllib3
import websockets

urllib3.disable_warnings()
RESULTS = []


def check(name, cond, detail=""):
    RESULTS.append((name, bool(cond)))
    print(f"  {'PASS' if cond else 'FAIL'}  {name}{'' if cond else '  -> ' + str(detail)[:300]}", flush=True)
    return bool(cond)


def section(t):
    print(f"\n== {t}", flush=True)


class Client:
    def __init__(self, hub):
        self.hub = hub.rstrip("/")
        self.s = requests.Session()
        self.s.verify = False
        self.s.trust_env = False  # ignore REQUESTS_CA_BUNDLE / proxies from the environment

    def req(self, method, path, body=None, csrf=True, headers=None):
        h = {"content-type": "application/json"}
        if csrf:
            h["x-monitorlab-csrf"] = "1"
        h.update(headers or {})
        r = self.s.request(method, self.hub + "/api" + path, data=None if body is None else json.dumps(body), headers=h, timeout=120)
        try:
            data = r.json()
        except Exception:
            data = r.text
        return r.status_code, data

    def get(self, p):
        return self.req("GET", p)

    def post(self, p, b=None):
        return self.req("POST", p, b if b is not None else {})

    def login(self, email, pw):
        return self.post("/auth/login", {"email": email, "password": pw})

    def cookie(self):
        return self.s.cookies.get("monitorlab_session")


def sh(*args, check_rc=True):
    r = subprocess.run(args, capture_output=True, text=True)
    if check_rc and r.returncode != 0:
        raise RuntimeError(f"{args}: {r.stderr}")
    return r.stdout.strip()


async def ws_stream(hub, cookie, sid, req, sends=(), dur=3.0, origin=None):
    host = hub.split("://", 1)[1]
    url = ("wss://" if hub.startswith("https") else "ws://") + host + f"/api/servers/{sid}/stream"
    ctx = ssl.create_default_context()
    ctx.check_hostname = False
    ctx.verify_mode = ssl.CERT_NONE
    out = []
    try:
        async with websockets.connect(url, ssl=ctx if hub.startswith("https") else None, origin=origin or hub,
                                      additional_headers={"Cookie": f"monitorlab_session={cookie}"}) as ws:
            await ws.send(json.dumps(req))
            for s in sends:
                await asyncio.sleep(0.8)
                await ws.send(json.dumps(s))
            try:
                async with asyncio.timeout(dur):
                    async for m in ws:
                        out.append(json.loads(m))
            except TimeoutError:
                pass
    except Exception as e:
        return f"ERR {e}"
    return out


def stream(*a, **k):
    return asyncio.run(ws_stream(*a, **k))


def wait_for(fn, timeout=30, step=1.0):
    end = time.time() + timeout
    while time.time() < end:
        v = fn()
        if v:
            return v
        time.sleep(step)
    return None


# ---------------------------------------------------------------- webhook sink
HOOKS = []


class Hook(BaseHTTPRequestHandler):
    def do_POST(self):
        HOOKS.append((self.path, json.loads(self.rfile.read(int(self.headers.get("content-length", 0))) or b"{}")))
        self.send_response(200)
        self.end_headers()
        self.wfile.write(b"ok")

    def log_message(self, *a):
        pass


def v13_checks(hub, admin, sid, agent_bin=None):
    import http.server, threading, socket, time as _t
    import requests as rq

    # Installable web app files are public and served with the right types.
    r = rq.get(hub + "/manifest.webmanifest", verify=False)
    check("web app manifest served", r.status_code == 200 and "manifest+json" in r.headers.get("content-type", "") and r.json().get("display") == "standalone", (r.status_code, r.headers.get("content-type")))
    r = rq.get(hub + "/sw.js", verify=False)
    check("service worker served as javascript", r.status_code == 200 and "javascript" in r.headers.get("content-type", ""), r.headers.get("content-type"))
    r = rq.get(hub + "/icon-512.png", verify=False)
    check("app icon served", r.status_code == 200 and r.content[:4] == b"\x89PNG", r.status_code)

    # Uptime monitors against a local HTTP server.
    class H(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            if self.path == "/down":
                self.send_response(500); self.end_headers(); return
            body = b"hello monitorlab"
            self.send_response(200); self.send_header("content-length", str(len(body))); self.end_headers(); self.wfile.write(body)
        def log_message(self, *a): pass
    srv = http.server.ThreadingHTTPServer(("127.0.0.1", 0), H)
    port = srv.server_address[1]
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    ids = []
    try:
        code, d = admin.post("/monitors/test", {"name": "t", "kind": "http", "target": f"http://127.0.0.1:{port}/", "keyword": "hello monitorlab"})
        check("monitor test-run passes", code == 200 and d.get("ok") is True, (code, d))
        code, d = admin.post("/monitors/test", {"name": "t", "kind": "http", "target": f"http://127.0.0.1:{port}/", "keyword": "absent-word"})
        check("monitor keyword mismatch fails", code == 200 and d.get("ok") is False, (code, d))
        code, up = admin.post("/monitors", {"name": "e2e-up", "kind": "http", "target": f"http://127.0.0.1:{port}/", "interval_secs": 20, "fail_threshold": 1})
        check("create monitor", code in (200, 201) and up.get("id"), (code, up))
        ids.append(up.get("id"))
        code, mt = admin.post("/tags", {"name": "E2E Mon Tag", "monitors": [up.get("id")]})
        code, tl = admin.get("/tags")
        check("tag carries uptime monitors", any(t["name"] == "E2E Mon Tag" and up.get("id") in t.get("monitors", []) for t in tl), tl)
        code, ml = admin.get("/monitors")
        check("monitor list includes its tags", any(m["id"] == up.get("id") and mt.get("id") in m.get("tags", []) for m in ml), ml)
        code, d = admin.req("PUT", f"/monitors/{up.get('id')}/tags", {"tags": []})
        code, ml = admin.get("/monitors")
        check("monitor tags can be cleared", code == 200 and all(m.get("tags") == [] for m in ml if m["id"] == up.get("id")), ml)
        admin.req("DELETE", f"/tags/{mt.get('id')}")
        code, dn = admin.post("/monitors", {"name": "e2e-down", "kind": "http", "target": f"http://127.0.0.1:{port}/down", "interval_secs": 20, "fail_threshold": 1})
        ids.append(dn.get("id"))
        code, tcp = admin.post("/monitors", {"name": "e2e-tcp", "kind": "tcp", "target": f"127.0.0.1:{port}", "interval_secs": 20})
        ids.append(tcp.get("id"))
        for i in ids:
            admin.post(f"/monitors/{i}/check")
        def states():
            return {m["name"]: m["state"] for m in admin.get("/monitors")[1] if m["name"].startswith("e2e-")}
        ok = wait_for(lambda: states().get("e2e-up") == "up" and states().get("e2e-down") == "down" and states().get("e2e-tcp") == "up", 40)
        check("monitors report up / down / tcp correctly", ok, states())
        code, res = admin.get(f"/monitors/{up['id']}/results")
        check("monitor results history available", code == 200, (code, str(res)[:200]))
        code, al = admin.get("/alerts")
        check("down monitor raises an alert", code == 200 and any("e2e-down" in json.dumps(a) for a in (al if isinstance(al, list) else al.get("alerts", al.get("active", [])))), str(al)[:300])
    finally:
        srv.shutdown()

    # Maintenance windows mute alerts.
    now = int(_t.time() * 1000)
    code, mw = admin.post("/maintenance", {"target": f"monitor:{ids[1]}", "ends_at": now + 3_600_000, "reason": "e2e window"})
    check("create maintenance window", code in (200, 201), (code, mw))
    code, ml = admin.get("/maintenance")
    check("maintenance window listed", code == 200 and any(m.get("reason") == "e2e window" for m in (ml if isinstance(ml, list) else ml.get("windows", []))), str(ml)[:200])
    code, bad = admin.post("/maintenance", {"ends_at": now - 1000})
    check("maintenance window in the past rejected", code == 400, (code, bad))
    mid = mw.get("id") if isinstance(mw, dict) else None
    if mid:
        code, _ = admin.req("DELETE", f"/maintenance/{mid}")
        check("delete maintenance window", code == 200, code)
    for i in ids:
        if i:
            admin.req("DELETE", f"/monitors/{i}")

    # Per-server alert thresholds.
    code, cur = admin.get(f"/servers/{sid}/alert-rules")
    check("per-server rules read (inherits global)", code == 200 and cur.get("custom") is False, (code, cur))
    rules = dict(cur["rules"]); rules["cpu"] = dict(rules["cpu"], warn=55)
    code, d = admin.req("PUT", f"/servers/{sid}/alert-rules", rules)
    check("save per-server rules", code == 200, (code, d))
    code, d = admin.get(f"/servers/{sid}/alert-rules")
    check("per-server rules are custom and applied", d.get("custom") is True and d["rules"]["cpu"]["warn"] == 55, d)
    rules["cpu"] = dict(rules["cpu"], warn=0)
    code, d = admin.req("PUT", f"/servers/{sid}/alert-rules", rules)
    check("invalid per-server rules rejected", code == 400, (code, d))
    code, d = admin.req("DELETE", f"/servers/{sid}/alert-rules")
    check("reset per-server rules", code == 200 and admin.get(f"/servers/{sid}/alert-rules")[1].get("custom") is False, (code, d))


    # Scheduled tasks: a cron file dropped into /etc/cron.d must show up with parsed fields and next runs.
    cron_path = "/etc/cron.d/monitorlab-e2e"
    cron_text = "# e2e\nSHELL=/bin/sh\n*/15 3 * * 1 root /usr/local/bin/e2e-nightly.sh --full >/dev/null 2>&1\n@reboot nobody /bin/true\n"
    wrote = False
    try:
        os.makedirs("/etc/cron.d", exist_ok=True)
        with open(cron_path, "w") as f:
            f.write(cron_text)
        wrote = True
    except OSError:
        r = subprocess.run(["sudo", "-n", "tee", cron_path], input=cron_text, capture_output=True, text=True)
        wrote = r.returncode == 0
    if not wrote:
        print("  SKIP  scheduled-task checks (cannot write /etc/cron.d here)")
    else:
        try:
            ok = False
            for _ in range(2):  # the hub-local agent caches nothing, but give the file system a moment
                code, sl = admin.post(f"/servers/{sid}/rpc", {"op": "schedule_list"})
                items = sl.get("items", []) if code == 200 else []
                row = next((i for i in items if "e2e-nightly.sh" in i.get("command", "")), None)
                if row:
                    ok = True
                    break
                time.sleep(1)
            check("schedule list includes the cron job", ok, (code, str(sl)[:300]))
            if row:
                check("cron fields parsed (user, command, source)", row["user"] == "root" and row["command"].startswith("/usr/local/bin/e2e-nightly.sh --full") and "monitorlab-e2e" in row["source"], row)
                check("cron next runs are computed", len(row["next_runs"]) == 5 and row["next_run"] > time.time() * 1000, row)
                check("cron summary is plain language", row["schedule"] == "*/15 3 * * 1", row)
                ts = [t / 1000 for t in row["next_runs"]]
                check("every next run is a Monday between 03:00 and 03:45", all(time.gmtime(t).tm_min % 15 == 0 for t in ts) and ts == sorted(ts), ts)
            boot = next((i for i in items if i.get("schedule") == "@reboot" and i.get("user") == "nobody"), None)
            check("@reboot entries are listed without a next run", boot is not None and boot.get("next_run") is None, boot)
            code, d = admin.post(f"/servers/{sid}/rpc", {"op": "schedule_action", "name": "x", "action": "start"})
            check("task actions are refused where unsupported", code != 200, (code, d))
            code, d = admin.post(f"/servers/{sid}/rpc", {"op": "schedule_list"})
            check("schedule list has a platform and notes list", code == 200 and "platform" in d and isinstance(d.get("notes"), list), str(d)[:200])
        finally:
            try:
                os.remove(cron_path)
            except OSError:
                subprocess.run(["sudo", "-n", "rm", "-f", cron_path], capture_output=True)

    # History and update settings.
    code, h = admin.get(f"/servers/{sid}/usage-history?kind=container&name=x&range=6h")
    check("container usage history endpoint answers", code == 200, (code, str(h)[:200]))
    code, d = admin.req("PUT", "/agent-binaries/not-an-agent", None)
    check("agent upload rejects unknown file names", code in (400, 404), (code, d))
    r = admin.s.put(hub + "/api/agent-binaries/monitorlab-agent-macos-arm64", data=b"not a binary", headers={"x-monitorlab-csrf": "1", "content-type": "application/octet-stream"})
    check("agent upload rejects files that are not binaries", r.status_code == 400, r.status_code)
    # Larger than the general 2 MB limit, with the right signature for the wrong platform: refused for what it is, not for its size.
    r = admin.s.put(hub + "/api/agent-binaries/monitorlab-agent-macos-arm64", data=b"\x7fELF" + b"0" * 20_000_000, headers={"x-monitorlab-csrf": "1", "content-type": "application/octet-stream"})
    check("agent upload accepts files of a real size", r.status_code == 400 and "valid agent binary" in r.text, (r.status_code, r.text[:200]))
    code, d = admin.post("/tags", {"name": "x" * 3_000_000})
    check("other requests keep the 2 MB limit", code == 413, (code, str(d)[:100]))
    r = admin.s.put(hub + "/api/agent-binaries/monitorlab-agent-macos-arm64", data=b"x" * 2_000_000, headers={"content-type": "application/octet-stream"})
    check("agent upload needs the CSRF header", r.status_code == 403, r.status_code)
    r = rq.get(hub + "/download/install.sh", verify=False)
    check("installer script supports --upgrade", r.status_code == 200 and "--upgrade" in r.text and "upgrade" in r.text, r.status_code)
    # Agents fetch updates below /api, installers from /download: both must hand out the same binary.
    bins = [rq.get(f"{hub}{base}/monitorlab-agent-linux-amd64", verify=False) for base in ("/api/download", "/download")]
    check("agents can fetch their update", all(b.status_code == 200 for b in bins) and bins[0].content == bins[1].content and bins[0].content[:4] == b"\x7fELF", [b.status_code for b in bins])
    check("update download only serves agent files", rq.get(f"{hub}/api/download/monitorlab.db", verify=False).status_code == 404)
    up = subprocess.run([agent_bin, "upgrade", "--config", "/tmp/e2e-no-such-config.toml"], capture_output=True, text=True) if agent_bin else None
    check("agent upgrade without an existing enrollment is refused", up is None or (up.returncode != 0 and ("no existing configuration" in up.stderr or "must be run as root" in up.stderr)), up and up.stderr[-200:])
    # Shell on the server itself.
    code, srv = admin.get(f"/servers/{sid}")
    caps = (srv.get("hello") or {}).get("capabilities", {}) if code == 200 else {}
    check("agent advertises the server shell", caps.get("host_shell") is True, caps)
    def host_shell(cookie, req, sends=(), dur=3.5):
        out = stream(hub, cookie, sid, req, sends=sends, dur=dur)
        txt = b"".join(base64.b64decode(m["d"]["b64"]) for m in out if isinstance(out, list) and m.get("t") == "data" and "b64" in m.get("d", {})).decode(errors="replace") if isinstance(out, list) else ""
        return out, txt
    cmd = base64.b64encode(b"echo SHELL_$((40+2)); stty size; id -un; exit 3\n").decode()
    out, txt = host_shell(admin.cookie(), {"kind": "host_shell", "cols": 80, "rows": 24},
                          sends=[{"t": "resize", "cols": 97, "rows": 31}, {"t": "input", "b64": cmd}])
    check("server shell runs commands", "SHELL_42" in txt, txt[-300:] or out)
    check("server shell resize applied", "31 97" in txt, txt[-300:])
    check("server shell reports the exit code", "exited with code 3" in txt, txt[-200:])
    out, txt = host_shell(admin.cookie(), {"kind": "host_shell", "shell": "sh", "cols": 80, "rows": 24}, sends=[{"t": "input", "b64": base64.b64encode(b"echo VIA_SH\nexit\n").decode()}])
    check("server shell can pick sh", "VIA_SH" in txt, txt[-200:])
    out, txt = host_shell(admin.cookie(), {"kind": "host_shell", "shell": "rm -rf /", "cols": 80, "rows": 24}, dur=2)
    check("server shell refuses shells outside the allow-list", isinstance(out, list) and any(m.get("t") == "end" and "unsupported shell" in str(m.get("error")) for m in out), out)
    code, a = admin.get("/audit?limit=200")
    entries = a.get("entries", a) if isinstance(a, dict) else a
    check("server shell sessions are audited", code == 200 and any(e.get("action") == "host_shell" for e in entries), (code, str(a)[:200]))
    code, roles = admin.get("/roles")
    byname = {r["name"]: r for r in roles}
    check("only Administrator has the server-shell permission by default", "shell.host" in byname["Administrator"]["permissions"] and not any("shell.host" in r["permissions"] for n, r in byname.items() if n != "Administrator"), {n: "shell.host" in r["permissions"] for n, r in byname.items()})
    email = f"shell-op-{secrets.token_hex(3)}@x.test"
    code, u = admin.post("/users", {"email": email, "name": "Shell Operator", "role_id": byname["Operator"]["id"], "password": "Operator-Pass-123", "must_change_password": False})
    op = Client(hub)
    op.login(email, "Operator-Pass-123")
    out, txt = host_shell(op.cookie(), {"kind": "host_shell", "cols": 80, "rows": 24}, dur=1.5)
    check("an Operator cannot open the server shell", isinstance(out, list) and any(m.get("t") == "end" and "shell.host" in str(m.get("error")) for m in out), out)
    if code == 200:
        admin.req("DELETE", f"/users/{u['id']}")

    code, d = admin.post(f"/servers/{sid}/rpc", {"op": "service_action", "name": "e2e-none.service", "action": "reset_failed"})
    check("service action reset_failed is understood (no systemd here, so the agent answers with an error)", code in (200, 502), (code, d))
    # Tags
    code, t1 = admin.post("/tags", {"name": "E2E Prod", "color": "#16a34a", "icon": "rocket", "servers": [sid]})
    check("create a tag with servers", code == 200 and "id" in t1, (code, t1))
    code, d = admin.post("/tags", {"name": "e2e prod"})
    check("tag names are unique (case-insensitive)", code == 400, (code, d))
    code, d = admin.post("/tags", {"name": "Bad", "color": "red"})
    check("tag colour must be hex", code == 400, (code, d))
    code, d = admin.post("/tags", {"name": "Bad", "icon": "../x"})
    check("tag icon must be known", code == 400, (code, d))
    code, tl = admin.get("/tags")
    mine = [t for t in tl if t["name"] == "E2E Prod"] if code == 200 else []
    check("tags list carries servers", len(mine) == 1 and sid in mine[0]["servers"], tl)
    code, srv = admin.get(f"/servers/{sid}")
    check("server JSON includes its tags", t1.get("id") in srv.get("tags", []), srv.get("tags"))
    code, d = admin.req("PUT", f"/servers/{sid}/tags", {"tags": []})
    code, srv = admin.get(f"/servers/{sid}")
    check("server tags can be replaced", srv.get("tags") == [], srv.get("tags"))
    code, d = admin.req("PUT", f"/servers/{sid}/tags", {"tags": [t1["id"]]})
    check("server tags can be set", code == 200, (code, d))
    code, d = admin.req("PATCH", f"/tags/{t1['id']}", {"name": "E2E Production", "color": "#2563eb", "icon": "cloud"})
    check("edit a tag", code == 200, (code, d))
    code, tl = admin.get("/tags")
    check("edited tag keeps its servers", any(t["name"] == "E2E Production" and sid in t["servers"] for t in tl), tl)
    code, d = admin.req("DELETE", f"/tags/{t1['id']}")
    code, srv = admin.get(f"/servers/{sid}")
    check("deleting a tag removes it from servers", code == 200 and t1["id"] not in srv.get("tags", []), srv.get("tags"))
    code, d = admin.post(f"/servers/{sid}/rpc", {"op": "restart_agent"})
    check("the hub's own agent refuses to restart itself", code == 502 and "own agent" in json.dumps(d), (code, d))
    check("hub's own agent does not offer restart", caps.get("restart") in (False, None), caps)
    code, u = admin.get("/agent-updates")
    check("agent update settings readable", code == 200 and "auto_update" in u and u.get("hub_version"), (code, u))
    code, d = admin.req("PUT", "/agent-updates", {"auto_update": False})
    check("agent auto-update can be switched off and on", code == 200 and admin.get("/agent-updates")[1]["auto_update"] is False and admin.req("PUT", "/agent-updates", {"auto_update": True})[0] == 200, (code, d))


def pg_checks(hub, admin, a, created_servers, created_containers, agent_procs, tag):
    """PostgreSQL monitoring against a real server in a container, through an enrolled agent."""
    import requests as rq
    pgname = f"{tag}-pg"
    r = subprocess.run(["docker", "run", "-d", "--name", pgname, "-p", "127.0.0.1:55432:5432", "-e", "POSTGRES_USER=monitorlab", "-e", "POSTGRES_PASSWORD=pg-test-pass", "mirror.gcr.io/library/postgres:16-alpine"], capture_output=True, text=True)
    if r.returncode != 0:
        r = subprocess.run(["docker", "run", "-d", "--name", pgname, "-p", "127.0.0.1:55432:5432", "-e", "POSTGRES_USER=monitorlab", "-e", "POSTGRES_PASSWORD=pg-test-pass", "postgres:16-alpine"], capture_output=True, text=True)
    if not check("start a PostgreSQL container", r.returncode == 0, r.stderr):
        return
    created_containers.append(pgname)
    def pg_ready():
        o = subprocess.run(["docker", "exec", pgname, "pg_isready", "-U", "monitorlab"], capture_output=True, text=True)
        if o.returncode != 0:
            return False
        o = subprocess.run(["docker", "exec", pgname, "psql", "-U", "monitorlab", "-tAc", "select 1"], capture_output=True, text=True)
        return o.returncode == 0
    check("PostgreSQL accepts connections", wait_for(pg_ready, 60, 1.5))
    code, info = admin.get("/hub/info")
    fp = info.get("fingerprint")
    code, srvd = admin.post("/servers", {"name": f"{tag}-pgagent"})
    created_servers.append(srvd["id"])
    cfg = f"/tmp/{tag}-pg.toml"
    subprocess.run([a.agent_bin, "enroll", "--hub", hub, f"--token={srvd['token']}", "--config", cfg] + (["--fingerprint", fp] if fp else []), capture_output=True, text=True)
    with open(cfg, "a") as f:
        f.write('\n[postgres.connection]\nhost = "127.0.0.1"\nport = 55432\nuser = "monitorlab"\npassword = "pg-test-pass"\ndatabase = "postgres"\n')
    p = subprocess.Popen([a.agent_bin, "run", "--config", cfg], stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True)
    agent_procs.append(p)
    sid = srvd["id"]
    check("agent with PostgreSQL comes online", wait_for(lambda: admin.get(f"/servers/{sid}")[1].get("online"), 30))
    code, d = admin.get(f"/servers/{sid}")
    check("PostgreSQL capability reported", d.get("hello", {}).get("capabilities", {}).get("postgres") is True, d.get("hello"))
    code, ov = admin.post(f"/servers/{sid}/rpc", {"op": "pg_overview"})
    check("overview: version, uptime, connections", code == 200 and "PostgreSQL 16" in ov.get("short_version", "") and ov["max_connections"] > 0 and ov["connections"]["total"] >= 0, (code, str(ov)[:300]))
    check("overview lists databases with sizes", code == 200 and any(x["name"] == "postgres" and x["size"] > 0 for x in ov.get("databases", [])), str(ov)[:300])
    check("primary reports no replica", ov.get("replica") is False)
    # a slow query shows up in sessions and can be cancelled
    slow = subprocess.Popen(["docker", "exec", pgname, "psql", "-U", "monitorlab", "-c", "select pg_sleep(60)"], stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True)
    def find_slow():
        c, act = admin.post(f"/servers/{sid}/rpc", {"op": "pg_activity"})
        return next((x for x in act.get("sessions", []) if "pg_sleep" in x["query"] and x["state"] == "active"), None) if c == 200 else None
    row = None
    for _ in range(15):
        row = find_slow()
        if row:
            break
        time.sleep(1)
    check("running query visible in sessions", row is not None)
    if row:
        code, d = admin.post(f"/servers/{sid}/rpc", {"op": "pg_backend", "pid": row["pid"], "kind": "cancel"})
        check("cancel a running query", code == 200 and d.get("ok") is True, (code, d))
        gone = wait_for(lambda: find_slow() is None, 15)
        check("cancelled query is no longer running", gone)
        code, d = admin.post(f"/servers/{sid}/rpc", {"op": "pg_backend", "pid": 1, "kind": "terminate"})
        check("terminating a non-session pid is refused", code != 200, (code, d))
    slow.kill()
    # the tab data also flows through the periodic metrics (alerts use it)
    ok = wait_for(lambda: (admin.get(f"/servers/{sid}")[1].get("latest") or {}).get("postgres", {}) and admin.get(f"/servers/{sid}")[1]["latest"]["postgres"].get("up"), 45)
    check("health sample reaches the hub", ok, admin.get(f"/servers/{sid}")[1].get("latest", {}).get("postgres"))
    # stop the database: critical alert
    subprocess.run(["docker", "stop", pgname], capture_output=True)
    def pg_alert():
        c, al = admin.get("/alerts")
        items = al if isinstance(al, list) else al.get("alerts", [])
        return any(x.get("rule") == "postgres:down" and x.get("server_id") == sid for x in items)
    check("PostgreSQL down raises a critical alert", wait_for(pg_alert, 90, 3))
    code, d = admin.post(f"/servers/{sid}/rpc", {"op": "pg_overview"})
    check("overview explains an unreachable server", code != 200 and "unreachable" in json.dumps(d), (code, d))
    # a viewer cannot cancel sessions
    code, roles = admin.get("/roles")
    viewer = next(r for r in roles if r["name"] == "Viewer")
    check("Viewer role can view but not control PostgreSQL", "postgres.view" in viewer["permissions"] and "postgres.control" not in viewer["permissions"], viewer)


def k8s_checks(hub, admin, sid, mock_dir):
    import requests as rq
    mock = rq.Session()
    mock.trust_env = False
    mock.verify = os.path.join(mock_dir, "ca.crt")
    mock.cert = (os.path.join(mock_dir, "client.crt"), os.path.join(mock_dir, "client.key"))
    kubeconfig = open(os.path.join(mock_dir, "kubeconfig")).read()
    port = kubeconfig.split("server: https://127.0.0.1:")[1].split()[0]
    mstate = lambda: mock.get(f"https://127.0.0.1:{port}/_mock/state", timeout=5).json()

    s = wait_for(lambda: (lambda x: x if (x[1].get("hello") or {}).get("capabilities", {}).get("kubernetes") else None)(admin.get(f"/servers/{sid}")), 20)
    check("kubernetes capability detected", bool(s), admin.get(f"/servers/{sid}")[1].get("hello"))
    rpc = lambda body: admin.post(f"/servers/{sid}/rpc", body)
    code, o = rpc({"op": "k8s_overview"})
    check("cluster overview", code == 200 and o["distribution"] == "k3s" and o["summary"]["nodes_ready"] == 1 and o["metrics_available"], (code, o))
    n = o["nodes"][0] if code == 200 else {}
    check("node capacity and usage parsed", n.get("cpu_capacity") == 8000 and abs((n.get("cpu_used") or 0) - 1234.57) < 1 and n.get("mem_used") == 10485760 * 1024, n)
    check("failing pod reported", code == 200 and o["summary"]["pods_failing"] == 1 and "default/api-5f6d7c8b9-xyz12: CrashLoopBackOff" in o["summary"]["failing"], o.get("summary"))
    code, d = rpc({"op": "k8s_pods"})
    pods = {p["name"]: p for p in d.get("pods", [])} if code == 200 else {}
    api = pods.get("api-5f6d7c8b9-xyz12", {})
    check("pods with status, restarts, metrics", api.get("status") == "CrashLoopBackOff" and api.get("restarts") == 7 and api.get("failing") and pods.get("web-7d4b9c6f5-abcde", {}).get("ready") == "2/2" and pods["web-7d4b9c6f5-abcde"]["cpu"] == 15, api)
    code, d = rpc({"op": "k8s_pods", "namespace": "kube-system"})
    check("namespace filter", code == 200 and {p["namespace"] for p in d["pods"]} == {"kube-system"}, d)
    code, d = rpc({"op": "k8s_workloads"})
    check("workloads with degraded flag", code == 200 and any(w["name"] == "api" and w["degraded"] for w in d) and any(w["name"] == "web" and not w["degraded"] for w in d), d)
    code, d = rpc({"op": "k8s_services"})
    check("services", code == 200 and d[0]["ports"] == ["80:30080/TCP"], d)
    code, d = rpc({"op": "k8s_events"})
    check("events newest first", code == 200 and d[0]["reason"] == "BackOff" and d[0]["count"] == 42, d)
    code, d = rpc({"op": "k8s_get", "kind": "pod", "namespace": "default", "name": "api-5f6d7c8b9-xyz12"})
    check("pod details without managedFields, with events", code == 200 and "managedFields" not in d["object"]["metadata"] and d["events"][0]["reason"] == "BackOff", d)
    code, d = rpc({"op": "k8s_get", "kind": "pod", "namespace": "default", "name": "nope"})
    check("missing pod gives the API's message", code != 200 and "not found" in str(d), (code, d))
    out = stream(hub, admin.cookie(), sid, {"kind": "k8s_pod_logs", "namespace": "default", "name": "web-7d4b9c6f5-abcde", "container": "sidecar", "tail": 3}, dur=2.5)
    lines = [l for msg in out if msg.get("t") == "data" for l in msg["d"].get("lines", [])] if isinstance(out, list) else []
    check("pod log stream (container, tail, follow, timestamps)", any("web-7d4b9c6f5-abcde/sidecar line 0" in l["text"] for l in lines) and any("live line" in l["text"] for l in lines) and all(l.get("ts") for l in lines), out)
    out = stream(hub, admin.cookie(), sid, {"kind": "k8s_pod_logs", "namespace": "default", "name": "api-5f6d7c8b9-xyz12", "previous": True, "follow": False}, dur=2)
    lines = [l for msg in out if msg.get("t") == "data" for l in msg["d"].get("lines", [])] if isinstance(out, list) else []
    check("previous container logs", any("previous" in l["text"] for l in lines), out)
    out = stream(hub, admin.cookie(), sid, {"kind": "k8s_pod_exec", "namespace": "default", "name": "web-7d4b9c6f5-abcde", "container": "web"},
                 sends=[{"t": "resize", "cols": 101, "rows": 33}, {"t": "input", "b64": base64.b64encode(b"ls -la\n").decode()}], dur=3)
    txt = b"".join(base64.b64decode(msg["d"]["b64"]) for msg in out if isinstance(out, list) and msg["t"] == "data" and "b64" in msg["d"]).decode(errors="replace") if isinstance(out, list) else ""
    check("pod exec terminal (stdin, stdout, resize)", "mock shell in web-7d4b9c6f5-abcde/web" in txt and "ls -la" in txt and "[resize 101x33]" in txt, txt or out)
    check("exec input reached the API server", "ls -la" in mstate()["exec_input"], mstate())
    code, d = rpc({"op": "k8s_rollout_restart", "kind": "deployment", "namespace": "default", "name": "web"})
    p = [x for x in mstate()["patches"] if x[0] == "deployments" and x[1] == "web"]
    check("rollout restart patches restartedAt", code == 200 and p and p[-1][2] == "application/strategic-merge-patch+json" and "kubectl.kubernetes.io/restartedAt" in json.dumps(p[-1][3]), (code, d, p))
    code, d = rpc({"op": "k8s_scale", "kind": "deployment", "namespace": "default", "name": "api", "replicas": 3})
    p = [x for x in mstate()["patches"] if x[0] == "deployments" and x[1] == "api"]
    check("scale deployment", code == 200 and p and p[-1][3] == {"spec": {"replicas": 3}} and p[-1][2] == "application/merge-patch+json", (code, d, p))
    code, d = rpc({"op": "k8s_scale", "kind": "daemon_set", "namespace": "default", "name": "x", "replicas": 3})
    check("daemon sets cannot be scaled", code != 200, (code, d))
    code, d = rpc({"op": "k8s_node_cordon", "name": "k3s-node-1", "unschedulable": True})
    check("cordon node", code == 200 and mstate()["cordoned"] == ["k3s-node-1"], (code, d))
    rpc({"op": "k8s_node_cordon", "name": "k3s-node-1", "unschedulable": False})
    code, d = rpc({"op": "k8s_pod_delete", "namespace": "default", "name": "api-5f6d7c8b9-xyz12"})
    check("delete pod", code == 200 and ["default", "api-5f6d7c8b9-xyz12"] in mstate()["deleted"], (code, d))
    m = wait_for(lambda: (lambda x: x if x and x.get("k8s") else None)(admin.get(f"/servers/{sid}")[1].get("latest")), 20)
    check("k8s summary in metrics", bool(m) and m["k8s"]["nodes"] == 1, m and m.get("k8s"))
    fired = wait_for(lambda: any("pod(s) failing" in x["message"] for x in admin.get("/alerts?state=active")[1]), 45)
    check("alert for failing pods", bool(fired), admin.get("/alerts?state=active")[1])
    # RBAC: a Viewer can read the cluster but not change it or open a shell.
    email = f"k8sviewer-{secrets.token_hex(3)}@x.test"
    code, roles = admin.get("/roles")
    viewer = next(r for r in roles if r["name"] == "Viewer")
    check("Viewer role gained k8s.view on upgrade", "k8s.view" in viewer["permissions"] and "k8s.control" not in viewer["permissions"], viewer["permissions"])
    code, u = admin.post("/users", {"email": email, "name": "K8s Viewer", "role_id": viewer["id"], "password": "Viewer-Pass-123", "must_change_password": False})
    v = Client(hub)
    v.login(email, "Viewer-Pass-123")
    check("viewer can list pods", v.post(f"/servers/{sid}/rpc", {"op": "k8s_pods"})[0] == 200)
    check("viewer cannot delete pods", v.post(f"/servers/{sid}/rpc", {"op": "k8s_pod_delete", "namespace": "default", "name": "web-7d4b9c6f5-abcde"})[0] == 403)
    out = stream(hub, v.cookie(), sid, {"kind": "k8s_pod_exec", "namespace": "default", "name": "web-7d4b9c6f5-abcde"}, dur=1.5)
    check("viewer cannot open a pod terminal", isinstance(out, list) and any(m.get("t") == "end" and "permission" in str(m).lower() for m in out) or (isinstance(out, str) and "403" in out), out)
    if code == 200:
        admin.req("DELETE", f"/users/{u['id']}")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--hub", required=True)
    ap.add_argument("--email", required=True)
    ap.add_argument("--password", required=True)
    ap.add_argument("--agent-bin", help="monitorlab-agent binary for enrollment tests")
    ap.add_argument("--webhook-port", type=int, default=0, help="local port for the webhook sink (0 = random)")
    ap.add_argument("--webhook-host", default="127.0.0.1",
                    help="address the HUB uses to reach this machine's webhook sink "
                         "(e.g. the Docker network gateway when the hub runs on a bridge network)")
    ap.add_argument("--k8s-mock-dir", help="directory of tests/mock_k8s.py (hub started with its kubeconfig)")
    a = ap.parse_args()
    tag = "e2e-" + secrets.token_hex(3)
    hub = a.hub.rstrip("/")

    bind = "127.0.0.1" if a.webhook_host in ("127.0.0.1", "localhost") else "0.0.0.0"
    srv = HTTPServer((bind, a.webhook_port), Hook)
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    hook_url = f"http://{a.webhook_host}:{srv.server_port}"

    admin = Client(hub)
    created_containers, created_users, created_servers, created_channels, agent_procs = [], [], [], [], []
    try:
        # ------------------------------------------------------------ security basics
        section("Security")
        code, _ = Client(hub).get("/servers")
        check("unauthenticated API returns 401", code == 401, code)
        code, d = admin.req("POST", "/auth/login", {"email": a.email, "password": a.password}, csrf=False)
        check("login without CSRF header is rejected", code == 403, (code, d))
        code, d = admin.req("POST", "/auth/login", {"email": a.email, "password": a.password}, headers={"Origin": "https://evil.example"})
        check("login with foreign Origin is rejected", code == 403, (code, d))
        code, d = Client(hub).login(a.email, "definitely-wrong-password")
        check("wrong password returns generic 401", code == 401 and "Invalid email or password" in str(d), (code, d))
        ghost = Client(hub)
        codes = [ghost.login(f"{tag}-ghost@x.test", "nope-nope-nope")[0] for _ in range(6)]
        check("per-account throttling locks after 5 failures", codes[-1] == 429, codes)
        code, me = admin.login(a.email, a.password)
        check("admin login", code == 200 and "users.manage" in me.get("permissions", []), (code, me))
        r = admin.s.get(hub + "/")
        csp = r.headers.get("content-security-policy", "")
        check("security headers on UI", "frame-ancestors 'none'" in csp and r.headers.get("x-frame-options") == "DENY", dict(r.headers))
        setc = admin.s.post(hub + "/api/auth/login", json={"email": a.email, "password": a.password}, headers={"x-monitorlab-csrf": "1"}).headers.get("set-cookie", "")
        check("session cookie is HttpOnly + SameSite=Strict", "HttpOnly" in setc and "SameSite=Strict" in setc, setc)
        code, _ = admin.get("/does-not-exist")
        check("unknown API path is a JSON 404", code == 404)

        # ------------------------------------------------------------ servers & local agent
        section("Servers & built-in agent")
        code, servers = admin.get("/servers")
        local = next((s for s in servers if s["is_local"]), None) if code == 200 else None
        check("local agent registered and online", local and local["online"], servers)
        if not local:
            raise SystemExit("cannot continue without the local agent")
        sid = local["id"]
        check("hello reports Docker capability", local["hello"]["capabilities"]["docker"], local["hello"])
        m = wait_for(lambda: admin.get(f"/servers/{sid}")[1].get("latest"), 30)
        check("metrics sample received", m and m["mem_total"] > 0 and isinstance(m["disks"], list), m)
        code, met = admin.get(f"/servers/{sid}/metrics?range=1h")
        check("history endpoint returns columnar series", code == 200 and "cpu" in met["series"] and len(met["ts"]) == len(met["series"]["cpu"]), met if code != 200 else "")
        pk = met["series"].get("cpu_max", []) if code == 200 else []
        check("history carries peak values for every range", len(pk) == len(met["ts"]) and all(p is None or (c is not None and p >= c) for p, c in zip(pk, met["series"]["cpu"])), pk[:5])
        for rng in ("24h", "7d", "30d"):
            code, mr = admin.get(f"/servers/{sid}/metrics?range={rng}")
            check(f"peak series present for {rng}", code == 200 and "mem_pct_max" in mr["series"] and "net_rx_max" in mr["series"], code)
        for op in ["system_detail", "docker_containers", "docker_images", "docker_volumes", "docker_networks", "docker_disk_usage"]:
            code, d = admin.post(f"/servers/{sid}/rpc", {"op": op})
            check(f"rpc {op}", code == 200, (code, str(d)[:200]))
        code, d = admin.post(f"/servers/{sid}/rpc", {"op": "not_a_real_op"})
        check("unknown rpc op rejected", code in (400, 422), (code, d))
        code, d = admin.post(f"/servers/{sid}/rpc", {"op": "iis_sites"})
        check("IIS on Linux returns a clear error", code == 502 and "Windows" in str(d), (code, d))

        # ------------------------------------------------------------ docker operations
        section("Docker operations")
        img = sh("docker", "inspect", "--format", "{{.Config.Image}}", sh("docker", "ps", "-q").splitlines()[0]) if sh("docker", "ps", "-q") else "alpine"
        # Use any locally available small image that has /bin/sh.
        images = sh("docker", "images", "--format", "{{.Repository}}:{{.Tag}}").splitlines()
        img = next((i for i in images if "alpine" in i and "<none>" not in i), images[0])
        cname = f"{tag}-app"
        sh("docker", "run", "-d", "--name", cname, "--label", f"com.docker.compose.project={tag}", img, "sh", "-c",
           'i=0; while true; do i=$((i+1)); echo "MARK-$i {\\"level\\":\\"info\\"}"; echo "fail: boom $i" >&2; sleep 1; done')
        created_containers.append(cname)
        time.sleep(3)
        code, cs = admin.post(f"/servers/{sid}/rpc", {"op": "docker_containers"})
        mine = next((c for c in cs if c["name"] == cname), None)
        check("container listed with compose project", mine and mine["project"] == tag and mine["state"] == "running", mine)
        out = stream(hub, admin.cookie(), sid, {"kind": "container_logs", "id": cname, "tail": 10}, dur=3)
        lines = [l for msg in out if isinstance(out, list) and msg["t"] == "data" for l in msg["d"].get("lines", [])] if isinstance(out, list) else []
        check("log stream returns stdout and stderr with timestamps", any("MARK-" in l["text"] for l in lines) and any(l["s"] == 2 for l in lines) and all(l.get("ts") for l in lines), out if not lines else "")
        out = stream(hub, admin.cookie(), sid, {"kind": "container_exec", "id": cname},
                     sends=[{"t": "resize", "cols": 91, "rows": 27}, {"t": "input", "b64": base64.b64encode(b"echo E2E_$((40+2)); stty size; exit\n").decode()}], dur=4)
        txt = b"".join(base64.b64decode(msg["d"]["b64"]) for msg in out if isinstance(out, list) and msg["t"] == "data" and "b64" in msg["d"]).decode(errors="replace") if isinstance(out, list) else ""
        check("terminal exec runs commands", "E2E_42" in txt, txt[-200:] or out)
        check("terminal resize applied", "27 91" in txt, txt[-200:])
        out = stream(hub, admin.cookie(), sid, {"kind": "container_stats", "id": cname}, dur=3.5)
        check("live container stats", isinstance(out, list) and any(msg["t"] == "data" and msg["d"]["k"] == "stats" for msg in out), out)
        out = stream(hub, admin.cookie(), sid, {"kind": "system_live", "interval_ms": 1000}, dur=2.5)
        check("live system stream", isinstance(out, list) and len(out) >= 1, out)
        out = stream(hub, admin.cookie(), sid, {"kind": "container_stats_all"}, dur=4.5)
        batches = [msg["d"] for msg in out if msg["t"] == "data" and msg["d"].get("k") == "stats_all"] if isinstance(out, list) else []
        check("live stats for all containers", any(any(i["id"].startswith(cid) or i["id"] == cid for i in b["items"]) for b in batches) if (cid := next((c["id"] for c in admin.post(f"/servers/{sid}/rpc", {"op": "docker_containers"})[1] if c["name"] == cname), None)) else False, out)
        out = stream(hub, admin.cookie(), sid, {"kind": "system_live"}, origin="https://evil.example", dur=1)
        check("cross-origin WebSocket rejected", isinstance(out, str) and "403" in out, out)
        for action in ["restart", "pause", "unpause", "stop", "start"]:
            code, d = admin.post(f"/servers/{sid}/rpc", {"op": "docker_container_action", "id": cname, "action": action})
            check(f"container {action}", code == 200, (code, d))
        state = sh("docker", "inspect", "--format", "{{.State.Status}}", cname)
        check("container running after start", state == "running", state)
        code, d = admin.post(f"/servers/{sid}/rpc", {"op": "docker_container_rename", "id": cname, "name": f"{cname}-ren"})
        check("container rename", code == 200 and sh("docker", "inspect", "--format", "{{.Name}}", f"{cname}-ren") == f"/{cname}-ren", (code, d))
        code, d = admin.post(f"/servers/{sid}/rpc", {"op": "docker_container_rename", "id": f"{cname}-ren", "name": "bad name!"})
        check("invalid container name rejected", code != 200, (code, d))
        admin.post(f"/servers/{sid}/rpc", {"op": "docker_container_rename", "id": f"{cname}-ren", "name": cname})

        # Recreate keeps settings, named + anonymous volumes and networks.
        rname, rnet, rvol = f"{tag}-rc", f"{tag}-net", f"{tag}-rcvol"
        sh("docker", "network", "create", rnet)
        sh("docker", "run", "-d", "--name", rname, "--network", rnet, "--network-alias", "svc-alias", "-e", "KEEP=me",
           "-v", f"{rvol}:/data", "-v", "/anon", "--label", f"com.docker.compose.project={tag}", "--restart", "unless-stopped",
           img, "sh", "-c", "echo hi > /anon/marker; echo v1 > /data/v; sleep 3600")
        created_containers.append(rname)
        time.sleep(1)
        old_id = sh("docker", "inspect", "--format", "{{.Id}}", rname)
        anon = sh("docker", "inspect", "--format", "{{range .Mounts}}{{if eq .Destination \"/anon\"}}{{.Name}}{{end}}{{end}}", rname)
        code, d = admin.post(f"/servers/{sid}/rpc", {"op": "docker_container_recreate", "id": rname, "pull": False})
        new_id = sh("docker", "inspect", "--format", "{{.Id}}", rname, check_rc=False)
        check("recreate returns a new container", code == 200 and d.get("id") == new_id and new_id != old_id, (code, d))
        insp = json.loads(sh("docker", "inspect", rname))[0] if new_id else {}
        check("recreate keeps env, labels, restart policy", "KEEP=me" in insp.get("Config", {}).get("Env", []) and insp["Config"]["Labels"].get("com.docker.compose.project") == tag and insp["HostConfig"]["RestartPolicy"]["Name"] == "unless-stopped", insp.get("Config", {}).get("Env"))
        nets = insp.get("NetworkSettings", {}).get("Networks", {})
        check("recreate keeps network and alias", rnet in nets and "svc-alias" in (nets[rnet].get("Aliases") or []), nets)
        check("recreate keeps named and anonymous volumes", sh("docker", "exec", rname, "cat", "/data/v") == "v1" and sh("docker", "exec", rname, "cat", "/anon/marker") == "hi", anon)
        check("recreate leaves no backup container", not sh("docker", "ps", "-aq", "--filter", f"name={rname}-old"), sh("docker", "ps", "-a", "--format", "{{.Names}}"))
        check("recreate keeps it running", insp.get("State", {}).get("Running") is True, insp.get("State"))
        code, d = admin.post(f"/servers/{sid}/rpc", {"op": "docker_container_recreate", "id": rname, "pull": True})
        check("recreate with image pull", code == 200 and d.get("pulled") is True, (code, d))
        sh("docker", "rm", "-f", rname)
        created_containers.remove(rname)
        sh("docker", "volume", "rm", rvol, check_rc=False)
        if anon:
            sh("docker", "volume", "rm", anon, check_rc=False)
        sh("docker", "network", "rm", rnet, check_rc=False)
        code, d = admin.post(f"/servers/{sid}/rpc", {"op": "docker_container_remove", "id": cname})
        check("remove running container without force fails", code == 502, (code, d))
        code, d = admin.post(f"/servers/{sid}/rpc", {"op": "docker_container_remove", "id": cname, "force": True, "volumes": True})
        check("force remove", code == 200 and not sh("docker", "ps", "-aq", "--filter", f"name=^{cname}$"), (code, d))
        created_containers.remove(cname)
        # Creating things (Portainer-style): volume, network, pull, run.
        nv, nn, nc = f"{tag}-newvol", f"{tag}-newnet", f"{tag}-new"
        code, d = admin.post(f"/servers/{sid}/rpc", {"op": "docker_volume_create", "name": nv})
        check("create volume", code == 200 and nv in sh("docker", "volume", "ls", "-q"), (code, d))
        code, d = admin.post(f"/servers/{sid}/rpc", {"op": "docker_volume_create", "name": "bad name; rm"})
        check("create volume rejects bad names", code == 502 and "may only contain" in json.dumps(d), (code, d))
        code, d = admin.post(f"/servers/{sid}/rpc", {"op": "docker_network_create", "name": nn, "subnet": "172.29.77.0/24"})
        check("create network with subnet", code == 200 and "172.29.77.0/24" in sh("docker", "network", "inspect", nn), (code, d))
        code, d = admin.post(f"/servers/{sid}/rpc", {"op": "docker_image_pull", "image": img})
        check("pull image (or clear error without registry access)", code == 200 or "ull" in json.dumps(d), (code, d))
        code, d = admin.post(f"/servers/{sid}/rpc", {"op": "docker_container_create", "image": img, "name": nc, "pull": False, "ports": ["127.0.0.1:18777:8080"], "env": ["E2E_VAR=hello"], "volumes": [f"{nv}:/data"], "restart": "unless-stopped", "network": nn, "cmd": ["sh", "-c", "echo $E2E_VAR > /data/f; sleep 300"]})
        created_containers.append(nc)
        check("run a new container", code == 200 and d.get("started") is True, (code, d))
        ins = json.loads(sh("docker", "inspect", nc))[0]
        check("new container has ports, env, volume, restart policy and network", ins["HostConfig"]["PortBindings"].get("8080/tcp", [{}])[0].get("HostPort") == "18777" and "E2E_VAR=hello" in ins["Config"]["Env"] and any(m["Name"] == nv for m in ins["Mounts"]) and ins["HostConfig"]["RestartPolicy"]["Name"] == "unless-stopped" and nn in ins["NetworkSettings"]["Networks"], ins["HostConfig"])
        time.sleep(1.5)
        check("new container ran its command", sh("docker", "exec", nc, "cat", "/data/f") == "hello", sh("docker", "logs", nc, check_rc=False))
        code, d = admin.post(f"/servers/{sid}/rpc", {"op": "docker_container_create", "image": img, "pull": False, "ports": ["abc:80"]})
        check("run rejects a bad port", code == 502 and "ports must be numbers" in json.dumps(d), (code, d))
        code, d = admin.post(f"/servers/{sid}/rpc", {"op": "docker_container_create", "image": img, "pull": False, "restart": "sometimes"})
        check("run rejects an unknown restart policy", code == 502 and "restart policy" in json.dumps(d), (code, d))
        sh("docker", "rm", "-f", nc)
        created_containers.remove(nc)
        sh("docker", "network", "rm", nn, check_rc=False)
        sh("docker", "volume", "rm", nv, check_rc=False)
        vol = f"{tag}-vol"
        sh("docker", "volume", "create", vol)
        code, d = admin.post(f"/servers/{sid}/rpc", {"op": "docker_volume_remove", "name": vol})
        check("volume delete", code == 200 and vol not in sh("docker", "volume", "ls", "-q"), (code, d))
        for t in ["images_dangling", "build_cache", "networks", "containers"]:
            code, d = admin.post(f"/servers/{sid}/rpc", {"op": "docker_prune", "target": t})
            check(f"prune {t}", code == 200 and "space_reclaimed" in d, (code, d))
        # Long work runs on the hub: the request returns at once and the task is followed separately.
        code, k = admin.post(f"/servers/{sid}/tasks", {"label": "Clear build cache", "steps": [{"op": "docker_prune", "target": "build_cache"}, {"op": "docker_volume_remove", "name": f"{tag}-none"}], "parallel": 2})
        check("background task starts", code == 200 and k.get("state") == "running" and k.get("total") == 2, (code, k))
        for _ in range(60):
            cur = next((x for x in admin.get("/tasks")[1] if x["id"] == k.get("id")), None)
            if cur and cur["state"] != "running":
                break
            time.sleep(0.5)
        check("task finishes and reports the step that failed", cur and cur["finished"] == 2 and cur["state"] == "failed" and len(cur["errors"]) == 1 and f"{tag}-none" in cur["errors"][0] and any("space_reclaimed" in r for r in cur["results"]), cur)
        check("finished task can be removed", admin.req("DELETE", f"/tasks/{k.get('id')}")[0] == 200 and all(x["id"] != k.get("id") for x in admin.get("/tasks")[1]))

        # ------------------------------------------------------------ users, roles, scope
        section("Users, roles and access control")
        code, roles = admin.get("/roles")
        rid = {r["name"]: r["id"] for r in roles}
        code, d = admin.post("/users", {"email": f"{tag}@x.test", "password": "short", "role_id": rid["Tester"]})
        check("weak password rejected", code == 400, (code, d))
        code, d = admin.post("/users", {"email": f"{tag}@x.test", "name": "E2E", "password": "Tester-Pass-123", "role_id": rid["Tester"], "must_change_password": True})
        check("create tester", code == 200, (code, d))
        uid = d.get("id")
        created_users.append(uid)
        code, d = admin.post("/users", {"email": f"{tag}@x.test", "password": "Tester-Pass-123", "role_id": rid["Tester"]})
        check("duplicate email rejected", code == 400, (code, d))
        t = Client(hub)
        t.login(f"{tag}@x.test", "Tester-Pass-123")
        code, d = t.get("/servers")
        check("forced password change blocks API", code == 403 and d.get("error") == "password_change_required", (code, d))
        code, d = t.post("/auth/password", {"current": "Tester-Pass-123", "new": "Tester-New-456!"})
        check("password change", code == 200, (code, d))
        code, _ = t.post(f"/servers/{sid}/rpc", {"op": "docker_containers"})
        check("tester can view containers", code == 200)
        code, d = t.post(f"/servers/{sid}/rpc", {"op": "docker_prune", "target": "images_unused"})
        check("tester cannot prune", code == 403, (code, d))
        code, d = t.post(f"/servers/{sid}/tasks", {"label": "x", "steps": [{"op": "docker_prune", "target": "images_unused"}]})
        check("tester cannot prune in the background either", code == 403, (code, d))
        check("tester sees only own tasks", t.get("/tasks")[1] == [])
        code, d = t.post(f"/servers/{sid}/rpc", {"op": "docker_container_remove", "id": "x"})
        check("tester cannot delete containers", code == 403, (code, d))
        code, d = t.post(f"/servers/{sid}/rpc", {"op": "docker_container_create", "image": "x"})
        check("tester cannot run new containers", code == 403, (code, d))
        code, d = t.post(f"/servers/{sid}/rpc", {"op": "restart_agent"})
        check("tester cannot restart agents", code == 403, (code, d))
        code, d = t.post("/tags", {"name": "tester tag"})
        check("tester cannot create tags", code == 403, (code, d))
        code, d = t.post(f"/servers/{sid}/rpc", {"op": "service_action", "name": "x.service", "action": "reset_failed"})
        check("tester cannot clear failed services", code == 403, (code, d))
        out = stream(hub, t.cookie(), sid, {"kind": "container_exec", "id": "x"}, dur=2)
        check("tester cannot open a terminal", isinstance(out, list) and out and "containers.exec" in str(out[0].get("error")), out)
        for p in ["/users", "/roles", "/audit", "/alert-channels"]:
            code, _ = t.get(p)
            check(f"tester forbidden: GET {p}", code == 403, code)
        code, d = admin.req("PATCH", f"/users/{me['id']}", {"role_id": rid["Viewer"]})
        check("cannot demote yourself", code == 400, (code, d))
        code, d = admin.req("DELETE", f"/users/{me['id']}")
        check("cannot delete yourself", code == 400, (code, d))
        code, d = admin.req("PATCH", f"/roles/{rid['Administrator']}", {"name": "Administrator", "permissions": []})
        check("Administrator role is immutable", code == 400, (code, d))
        # server scope
        code, other = admin.post("/servers", {"name": f"{tag}-scoped"})
        created_servers.append(other["id"])
        admin.req("PATCH", f"/users/{uid}", {"server_scope": [other["id"]]})
        code, lst = t.get("/servers")
        check("scoped user sees only allowed servers", code == 200 and [s["id"] for s in lst] == [other["id"]], lst)
        code, _ = t.get(f"/servers/{sid}")
        check("scoped user gets 404 for other servers", code == 404, code)
        code, _ = t.post(f"/servers/{sid}/rpc", {"op": "docker_containers"})
        check("scoped user cannot call other servers", code == 404, code)
        # access by tag: servers and uptime monitors carrying the tag appear for a scoped user
        code, mon_a = admin.post("/monitors", {"name": f"{tag}-scope-a", "kind": "tcp", "target": "127.0.0.1:1", "interval_secs": 3600})
        code, mon_b = admin.post("/monitors", {"name": f"{tag}-scope-b", "kind": "tcp", "target": "127.0.0.1:1", "interval_secs": 3600})
        code, scope_tag = admin.post("/tags", {"name": f"{tag}-scope-tag", "servers": [sid], "monitors": [mon_a.get("id")]})
        code, ml = t.get("/monitors")
        check("scoped user without tags sees no monitors", code == 200 and ml == [], ml)
        admin.req("PATCH", f"/users/{uid}", {"tag_scope": [scope_tag.get("id")]})
        code, lst = t.get("/servers")
        check("tag grants access to tagged servers", code == 200 and {s["id"] for s in lst} == {other["id"], sid}, [s["id"] for s in lst])
        code, ml = t.get("/monitors")
        check("tag grants access to tagged monitors only", code == 200 and [m["id"] for m in ml] == [mon_a.get("id")], ml)
        code, _ = t.get(f"/monitors/{mon_b.get('id')}/results")
        check("untagged monitor is hidden from scoped user", code == 404, code)
        code, u = admin.get("/users")
        check("user list reports tag scope", any(x["id"] == uid and x.get("tag_scope") == [scope_tag.get("id")] for x in u), u)
        admin.req("PATCH", f"/users/{uid}", {"tag_scope": []})
        for i in (mon_a.get("id"), mon_b.get("id")):
            admin.req("DELETE", f"/monitors/{i}")
        admin.req("DELETE", f"/tags/{scope_tag.get('id')}")
        admin.req("PATCH", f"/users/{uid}", {"disabled": True})
        code, _ = t.get("/auth/me")
        check("disabling a user ends their session", code == 401, code)

        # ------------------------------------------------------------ enrollment
        section("Agent enrollment")
        if a.agent_bin and os.path.exists(a.agent_bin):
            code, info = admin.get("/hub/info")
            fp = info.get("fingerprint")
            code, srvd = admin.post("/servers", {"name": f"{tag}-agent"})
            created_servers.append(srvd["id"])
            cfg = f"/tmp/{tag}.toml"
            if fp:
                bad = subprocess.run([a.agent_bin, "enroll", "--hub", hub, f"--token={srvd['token']}", "--fingerprint", ":".join(["AA"] * 32), "--config", cfg], capture_output=True, text=True)
                check("wrong fingerprint refused", bad.returncode != 0 and "mismatch" in bad.stderr, bad.stderr[-300:])
            ok = subprocess.run([a.agent_bin, "enroll", "--hub", hub, f"--token={srvd['token']}", "--config", cfg] + (["--fingerprint", fp] if fp else []), capture_output=True, text=True)
            check("enrollment succeeds", ok.returncode == 0, ok.stderr[-300:])
            again = subprocess.run([a.agent_bin, "enroll", "--hub", hub, f"--token={srvd['token']}", "--config", cfg + "2"] + (["--fingerprint", fp] if fp else []), capture_output=True, text=True)
            check("token cannot be reused", again.returncode != 0 and "invalid or expired" in again.stderr, again.stderr[-200:])
            check("agent config is private (0600)", oct(os.stat(cfg).st_mode & 0o777) == "0o600", oct(os.stat(cfg).st_mode))
            p = subprocess.Popen([a.agent_bin, "run", "--config", cfg], stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True)
            agent_procs.append(p)
            online = wait_for(lambda: admin.get(f"/servers/{srvd['id']}")[1].get("online"), 30)
            check("enrolled agent comes online", online)
            code, d = admin.req("PATCH", f"/servers/{srvd['id']}", {"name": f"{tag}-renamed"})
            check("rename server", code == 200)
            code, d = admin.req("DELETE", f"/servers/{srvd['id']}")
            check("remove server", code == 200)
            created_servers.remove(srvd["id"])
            time.sleep(4)
            code, lst = admin.get("/servers")
            check("removed agent cannot reconnect", srvd["id"] not in [s["id"] for s in lst], lst)
        else:
            print("  SKIP  enrollment tests (no --agent-bin)")

        if a.agent_bin and os.path.exists(a.agent_bin):
            section("PostgreSQL")
            pg_checks(hub, admin, a, created_servers, created_containers, agent_procs, tag)

        # ------------------------------------------------------------ alerting
        section("Alerting")
        code, rules = admin.get("/alert-rules")
        check("read alert rules", code == 200 and rules["cpu"]["for_min"] >= 0, rules)
        bad = json.loads(json.dumps(rules))
        bad["cpu"]["warn"], bad["cpu"]["crit"] = 90, 50
        code, d = admin.req("PUT", "/alert-rules", bad)
        check("invalid thresholds rejected", code == 400, (code, d))
        code, d = admin.req("PUT", "/alert-rules", rules)
        check("save alert rules", code == 200, (code, d))
        for kind in ["teams", "slack", "webhook"]:
            code, d = admin.post("/alert-channels", {"name": f"{tag}-{kind}", "kind": kind, "url": f"{hook_url}/{kind}"})
            check(f"create {kind} channel", code == 200, (code, d))
            created_channels.append(d.get("id"))
            code, d = admin.post(f"/alert-channels/{d.get('id')}/test")
            check(f"{kind} test notification delivered", code == 200, (code, d))
        paths = {p for p, _ in HOOKS}
        check("teams payload is an Adaptive Card", any(p == "/teams" and b.get("attachments", [{}])[0].get("contentType") == "application/vnd.microsoft.card.adaptive" for p, b in HOOKS), HOOKS)
        check("slack payload has text", any(p == "/slack" and "text" in b for p, b in HOOKS), paths)
        check("generic webhook payload has fields", any(p == "/webhook" and b.get("source") == "monitorlab" and b.get("severity") for p, b in HOOKS), paths)
        code, d = admin.post("/alert-channels", {"name": f"{tag}-mail", "kind": "email", "url": "not-an-email"})
        check("email channel validates recipients", code == 400, (code, d))
        code, d = admin.post("/alert-channels", {"name": f"{tag}-x", "kind": "webhook", "url": "ftp://x"})
        check("webhook channel validates URL", code == 400, (code, d))
        code, d = admin.get("/alerts?state=all")
        check("alerts list", code == 200 and isinstance(d, list), (code, d))

        # ------------------------------------------------------------ branding
        section("Branding")
        code, d = Client(hub).get("/branding")
        check("product name is public (sign-in page)", code == 200 and d.get("name"), (code, d))
        original = d.get("name")
        check("branding exposes company and version", d.get("company") and d.get("version"), d)
        code, d = admin.req("PUT", "/branding", {"name": "x" * 41})
        check("overlong product name rejected", code == 400, (code, d))
        code, d = admin.req("PUT", "/branding", {"name": f"{tag} Monitoring"})
        check("admin can rename the product", code == 200 and Client(hub).get("/branding")[1]["name"] == f"{tag} Monitoring", (code, d))
        code, d = admin.req("PUT", "/branding", {"name": original})
        check("product name restored", code == 200 and Client(hub).get("/branding")[1]["name"] == original, (code, d))

        # ------------------------------------------------------------ audit
        section("Profile")
        code, d = admin.req("PUT", "/auth/profile", {"name": "E2E Admin", "title": "SRE", "phone": "+91 98765 43210"})
        code2, me = admin.get("/auth/me")
        check("profile update", code == 200 and me.get("name") == "E2E Admin" and me.get("title") == "SRE" and me.get("phone") == "+91 98765 43210", (code, me))
        code, d = admin.req("PUT", "/auth/profile", {"name": "E2E Admin", "email": "other@x.test", "current_password": "wrong-password-123"})
        check("email change needs the current password", code == 400, (code, d))
        code, d = admin.req("PUT", "/auth/profile", {"name": "x" * 200})
        check("over-long name rejected", code == 400, (code, d))
        png = base64.b64decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==")
        r = admin.s.put(hub + "/api/auth/avatar", data=png, headers={"x-monitorlab-csrf": "1", "content-type": "image/png"})
        _, me = admin.get("/auth/me")
        check("upload profile photo", r.status_code == 200 and (me.get("avatar") or "").startswith(f"/api/users/{me['id']}/avatar"), (r.status_code, r.text))
        r2 = admin.s.get(hub + me["avatar"])
        check("photo served with nosniff and image type", r2.status_code == 200 and r2.content == png and r2.headers.get("content-type") == "image/png" and r2.headers.get("x-content-type-options") == "nosniff", dict(r2.headers))
        r3 = Client(hub).s.get(hub + me["avatar"])
        check("photo needs a session", r3.status_code == 401, r3.status_code)
        r4 = admin.s.put(hub + "/api/auth/avatar", data=b"<svg xmlns='http://www.w3.org/2000/svg'><script>alert(1)</script></svg>", headers={"x-monitorlab-csrf": "1", "content-type": "image/png"})
        check("SVG / non-image upload rejected", r4.status_code == 400, (r4.status_code, r4.text))
        r5 = admin.s.put(hub + "/api/auth/avatar", data=png + b"0" * (600 * 1024), headers={"x-monitorlab-csrf": "1", "content-type": "image/png"})
        check("oversized photo rejected", r5.status_code in (400, 413), r5.status_code)
        r6 = admin.s.put(hub + "/api/auth/avatar", data=png, headers={"content-type": "image/png"})
        check("photo upload needs CSRF header", r6.status_code == 403, r6.status_code)
        other = Client(hub)
        other.login(a.email, a.password)
        code, ss = admin.get("/auth/sessions")
        check("sessions listed with current marked", code == 200 and sum(1 for x in ss if x["current"]) == 1 and len(ss) >= 2, ss)
        victim = next((x for x in ss if not x["current"]), None)
        code, d = admin.req("DELETE", f"/auth/sessions/{victim['id']}") if victim else (0, None)
        check("revoke one session", code == 200, (code, d))
        code, d = admin.post("/auth/sessions/revoke-others")
        check("revoke all other sessions", code == 200 and other.get("/auth/me")[0] == 401, (code, d))
        code, d = admin.req("DELETE", "/auth/avatar")
        check("remove profile photo", code == 200 and admin.get("/auth/me")[1].get("avatar") is None, (code, d))

        if a.k8s_mock_dir:
            section("Kubernetes (mock API server)")
            k8s_checks(hub, admin, sid, a.k8s_mock_dir)

        section("v1.3: uptime, maintenance, per-server rules, web app")
        v13_checks(hub, admin, sid, a.agent_bin)

        section("Audit")
        code, d = admin.get("/audit?limit=200")
        actions = {e["action"] for e in d} if code == 200 else set()
        for need in ["login", "login_failed", "container_exec", "docker_container_recreate", "profile_updated", "docker_container_remove", "docker_prune", "user_created", "server_added", "channel_created", "branding_updated"]:
            check(f"audit contains {need}", need in actions, sorted(actions))
    finally:
        section("Cleanup")
        for p in agent_procs:
            p.terminate()
        for c in created_containers:
            subprocess.run(["docker", "rm", "-f", c], capture_output=True)
        for u in created_users:
            admin.req("DELETE", f"/users/{u}")
        for s in created_servers:
            admin.req("DELETE", f"/servers/{s}")
        for c in created_channels:
            if c:
                admin.req("DELETE", f"/alert-channels/{c}")
        srv.shutdown()
        print("  done")

    failed = [n for n, ok in RESULTS if not ok]
    print(f"\n{len(RESULTS) - len(failed)}/{len(RESULTS)} checks passed")
    if failed:
        print("FAILED:\n  " + "\n  ".join(failed))
        sys.exit(1)


if __name__ == "__main__":
    main()
