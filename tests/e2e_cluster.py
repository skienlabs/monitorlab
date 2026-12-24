#!/usr/bin/env python3
"""
Checks against a REAL Kubernetes cluster and (optionally) a REAL SQL Server.

The hub must run with a kubeconfig of a throw-away cluster (k3s works well). Everything is created in
the namespace `mlab-e2e`, which is removed again.

  python3 tests/e2e_cluster.py --hub https://127.0.0.1:8443 --email … --password … --kubectl "k3s kubectl" \
      --image rancher/mirrored-library-busybox:1.36.1 [--sql 127.0.0.1:14330 --sql-user sa --sql-password …] [--helm helm]
"""
import argparse, base64, json, os, secrets, shlex, subprocess, sys, tempfile, time

sys.path.insert(0, os.path.dirname(__file__))
from e2e import Client, RESULTS, check, section, stream  # noqa: E402

NS = "mlab-e2e"
ap = argparse.ArgumentParser()
for a in ("hub", "email", "password", "image"):
    ap.add_argument(f"--{a}", required=True)
ap.add_argument("--kubectl", default="kubectl")
ap.add_argument("--helm")
ap.add_argument("--sql")
ap.add_argument("--sql-user", default="sa")
ap.add_argument("--sql-password", default="")
A = ap.parse_args()
IMG = A.image
T0 = time.time() * 1000


def kc(*args, inp=None, ok=True):
    r = subprocess.run(shlex.split(A.kubectl) + list(args), input=inp, capture_output=True, text=True)
    if ok and r.returncode:
        raise RuntimeError(r.stderr)
    return r.stdout.strip()


def wait(fn, secs=60, every=1.0):
    end = time.time() + secs
    while time.time() < end:
        v = fn()
        if v:
            return v
        time.sleep(every)
    return None


adm = Client(A.hub)
assert adm.login(A.email, A.password)[0] == 200, "login failed"
sid = next(s["id"] for s in adm.get("/servers")[1] if s["is_local"])
wait(lambda: (adm.get(f"/servers/{sid}")[1].get("hello") or {}).get("capabilities", {}).get("kubernetes"), 30)


def rpc(req, c=adm):
    return c.post(f"/servers/{sid}/rpc", req)


def task(label, steps, c=adm, secs=120):
    code, t = c.post(f"/servers/{sid}/tasks", {"label": label, "steps": steps})
    if code != 200:
        return code, t
    return code, wait(lambda: next((x for x in c.get("/tasks")[1] if x["id"] == t["id"] and x["state"] != "running"), None), secs)


def dep(name, tag_env="1", replicas=1, extra=""):
    return f"""apiVersion: apps/v1
kind: Deployment
metadata: {{name: {name}, namespace: {NS}}}
spec:
  replicas: {replicas}
  selector: {{matchLabels: {{app: {name}}}}}
  template:
    metadata: {{labels: {{app: {name}}}}}
    spec:
      terminationGracePeriodSeconds: 1
      containers:
      - name: app
        image: {IMG}
        command: [sh, -c, "while true; do echo {name}-$V tick; sleep 1; done"]
        env: [{{name: V, value: "{tag_env}"}}]
{extra}"""


def obj(group, version, resource, name, ns=NS, reveal=False, c=adm):
    return rpc({"op": "k8s_object", "group": group, "version": version, "resource": resource, "namespace": ns, "name": name, "reveal": reveal}, c)


def main():
    kc("delete", "ns", NS, "--ignore-not-found", "--wait=true")
    section("Discovery and tables")
    code, res = rpc({"op": "k8s_api_resources"})
    kinds = {r["kind"] for r in res} if code == 200 else set()
    check("discovery lists built-in types", {"Pod", "Deployment", "Secret", "StorageClass", "ClusterRole"} <= kinds, res if code != 200 else kinds)
    want = {tuple(x.split()) for x in kc("api-resources", "--verbs=list", "--no-headers", "-o", "name").splitlines()}
    check("as many types as kubectl knows", len(res) >= len(want), (len(res), len(want)))
    bad = []
    for r in res:
        c, t = rpc({"op": "k8s_list", "group": r["group"], "version": r["version"], "resource": r["resource"]})
        if c != 200 or not isinstance(t.get("rows"), list):
            bad.append((r["resource"], t))
    check("every type can be listed", not bad, bad[:3])

    section("Apply")
    multi = f"apiVersion: v1\nkind: Namespace\nmetadata: {{name: {NS}}}\n---\n" + dep("web") + f"""---
apiVersion: v1
kind: Secret
metadata: {{name: creds, namespace: {NS}}}
stringData: {{password: hunter2-secret}}
---
apiVersion: v1
kind: ConfigMap
metadata: {{name: conf, namespace: {NS}}}
data: {{MODE: visible-to-admins}}
"""
    code, d = rpc({"op": "k8s_apply", "yaml": multi, "dry_run": True})
    check("dry run of a new namespace with contents", code == 200 and d["failed"] == 0 and len(d["results"]) == 4, d)
    check("dry run changes nothing", NS not in kc("get", "ns", "-o", "name"))
    code, d = rpc({"op": "k8s_apply", "yaml": multi})
    check("apply creates everything", code == 200 and d["failed"] == 0 and {r["action"] for r in d["results"]} == {"created"}, d)
    check("secret values are not echoed", "hunter2" not in json.dumps(d) and base64.b64encode(b"hunter2-secret").decode() not in json.dumps(d))
    code, d = rpc({"op": "k8s_apply", "yaml": multi})
    check("applying the same again changes nothing", {r["action"] for r in d["results"]} == {"unchanged"}, [r["action"] for r in d["results"]])
    code, d = rpc({"op": "k8s_apply", "yaml": "kind: Nonsense\napiVersion: v1\nmetadata: {name: x}"})
    check("unknown kind is reported per object", code == 200 and d["failed"] == 1 and "does not know" in d["results"][0]["error"], d)
    code, d = rpc({"op": "k8s_apply", "yaml": "a: [1"})
    check("broken YAML is a clear error", code == 502 and "YAML" in str(d), d)
    check("deployment is ready", wait(lambda: kc("-n", NS, "get", "deploy", "web", "-o", "jsonpath={.status.readyReplicas}") == "1"))

    section("Secrets")
    code, d = obj("", "v1", "secrets", "creds")
    enc = base64.b64encode(b"hunter2-secret").decode()
    check("secret is hidden by default", code == 200 and d["hidden"] and enc not in json.dumps(d), d)
    code, d = obj("", "v1", "secrets", "creds", reveal=True)
    check("administrator can show it", code == 200 and enc in d["yaml"], d)
    check("showing it is in the audit log", any(a["action"] == "k8s_object" and "creds" in (a["detail"] or "") for a in audit()), "")
    check("no secret in the audit log", "hunter2" not in json.dumps(audit()) and enc not in json.dumps(audit()))
    hidden = obj("", "v1", "secrets", "creds")[1]["yaml"]
    code, d = rpc({"op": "k8s_apply", "yaml": hidden, "replace": True})
    check("saving a hidden secret is refused", d["failed"] == 1 and "hidden" in d["results"][0]["error"], d)
    check("and it is intact", kc("-n", NS, "get", "secret", "creds", "-o", "jsonpath={.data.password}") == enc)

    section("Editor")
    y = obj("apps", "v1", "deployments", "web")[1]["yaml"]
    check("YAML starts with apiVersion, kind, metadata", y.startswith("apiVersion: apps/v1\nkind: Deployment\nmetadata:"), y[:80])
    y2 = y.replace("- name: V\n          value: '1'", "- name: V\n          value: '2'")
    check("test edits the YAML", y2 != y, y)
    code, d = rpc({"op": "k8s_apply", "yaml": y2, "replace": True, "dry_run": True})
    check("preview shows before and after", d["results"][0]["action"] == "updated" and "value: '1'" in d["results"][0]["before"] and "value: '2'" in d["results"][0]["after"], d)
    code, d = rpc({"op": "k8s_apply", "yaml": y2, "replace": True})
    check("save", d["failed"] == 0 and kc("-n", NS, "get", "deploy", "web", "-o", "jsonpath={.spec.template.spec.containers[0].env[0].value}") == "2", d)
    code, d = rpc({"op": "k8s_apply", "yaml": y.replace("replicas: 1", "replicas: 3"), "replace": True})
    check("saving an outdated copy is a conflict", d["failed"] == 1 and d["results"][0]["conflict"], d)

    section("Rollouts")
    # The timeline looks every 30 s: let it see the current state before the changes below.
    seen = wait(lambda: any(x["name"] == "web" and x["ts"] > T0 for x in adm.get(f"/servers/{sid}/k8s/timeline?namespace={NS}")[1]), 60, 2)
    check("timeline records the new deployment", seen)
    H = {"op": "k8s_rollout_history", "kind": "deployment", "namespace": NS, "name": "web"}
    code, h = rpc(H)
    check("two revisions", code == 200 and [r["revision"] for r in h["revisions"]] == [2, 1] and h["revisions"][0]["current"], h)
    check("revision template has no hash label", "pod-template-hash" not in h["revisions"][1]["template"])
    code, d = rpc({"op": "k8s_rollback", "kind": "deployment", "namespace": NS, "name": "web", "revision": 1})
    check("rollback restores the old template", code == 200 and kc("-n", NS, "get", "deploy", "web", "-o", "jsonpath={.spec.template.spec.containers[0].env[0].value}") == "1", d)
    rpc({"op": "k8s_rollout_pause", "namespace": NS, "name": "web", "paused": True})
    check("pause", kc("-n", NS, "get", "deploy", "web", "-o", "jsonpath={.spec.paused}") == "true")
    check("a paused rollout cannot be rolled back", rpc({"op": "k8s_rollback", "kind": "deployment", "namespace": NS, "name": "web", "revision": 2})[0] == 502)
    rpc({"op": "k8s_rollout_pause", "namespace": NS, "name": "web", "paused": False})
    check("resume", kc("-n", NS, "get", "deploy", "web", "-o", "jsonpath={.spec.paused}") == "")
    sts = dep("db").replace("kind: Deployment", "kind: StatefulSet").replace("  replicas: 1", "  serviceName: db\n  replicas: 1")
    ds = dep("agent").replace("kind: Deployment", "kind: DaemonSet").replace("  replicas: 1\n", "")
    for kind, name, text in (("stateful_set", "db", sts), ("daemon_set", "agent", ds)):
        rpc({"op": "k8s_apply", "yaml": text})
        rpc({"op": "k8s_apply", "yaml": text.replace('value: "1"', 'value: "9"')})
        code, h = wait(lambda: (lambda x: x if len(x[1].get("revisions", [])) == 2 else None)(rpc({"op": "k8s_rollout_history", "kind": kind, "namespace": NS, "name": name})), 20) or (0, {})
        code, d = rpc({"op": "k8s_rollback", "kind": kind, "namespace": NS, "name": name, "revision": 1})
        res_name = {"stateful_set": "sts", "daemon_set": "ds"}[kind]
        check(f"rollback of a {kind}", code == 200 and kc("-n", NS, "get", res_name, name, "-o", "jsonpath={.spec.template.spec.containers[0].env[0].value}") == "1", (h, d))
    code, d = rpc({"op": "k8s_set_image", "kind": "deployment", "namespace": NS, "name": "web", "container": "app", "image": "rancher/does-not-exist:1"})
    check("change image", code == 200 and "does-not-exist" in kc("-n", NS, "get", "deploy", "web", "-o", "jsonpath={.spec.template.spec.containers[0].image}"), d)
    check("unknown container is refused", rpc({"op": "k8s_set_image", "kind": "deployment", "namespace": NS, "name": "web", "container": "nope", "image": "x"})[0] == 502)

    section("Checks, map, timeline")
    f = wait(lambda: [x for x in rpc({"op": "k8s_health", "namespace": NS})[1].get("findings", []) if x["rule"] == "image-pull"], 40)
    check("health check finds the image that cannot be pulled", bool(f) and "does-not-exist" in f[0]["detail"], f)
    code, hh = rpc({"op": "k8s_health"})
    check("health check of the whole cluster", code == 200 and hh["checked"] > 10 and hh["skipped"] == [], {k: hh.get(k) for k in ("checked", "skipped")})
    code, m = rpc({"op": "k8s_topology", "namespace": NS})
    ids = {n["id"] for n in m["nodes"]}
    check("map links workloads to pods", ["deployment/web"] == [e[0] for e in m["edges"] if e[1].startswith("pod/web-")][:1] and all(a in ids and b in ids for a, b in m["edges"]), m)
    rows = wait(lambda: (lambda r: r if any(x["title"] == "New image" and x["name"] == "web" and x["ts"] > T0 for x in r) else None)(adm.get(f"/servers/{sid}/k8s/timeline?namespace={NS}")[1]), 75, 3)
    check("timeline records the image change", bool(rows), rows and [r["title"] for r in rows])
    check("timeline can be read per workload", all(r["name"].startswith("web") for r in adm.get(f"/servers/{sid}/k8s/timeline?workload=web")[1]))
    code, d = adm.get(f"/servers/{sid}/k8s/sizing")
    check("sizing lists workloads", code == 200 and any(w["name"] == "web" for w in d["workloads"]), d)
    check("volume usage answers", rpc({"op": "k8s_volumes"})[0] == 200)

    section("Logs and debug container")
    rpc({"op": "k8s_apply", "yaml": dep("web", "5", 2), "force": True})
    wait(lambda: kc("-n", NS, "get", "deploy", "web", "-o", "jsonpath={.status.readyReplicas}/{.status.updatedReplicas}") == "2/2", 60)
    out = stream(A.hub, adm.cookie(), sid, {"kind": "k8s_workload_logs", "workload": "deployment", "namespace": NS, "name": "web", "tail": 5}, dur=6)
    srcs = {l.get("src") for m in out if m.get("t") == "data" for l in m["d"].get("lines", [])}
    check("merged logs carry both pods", len([s for s in srcs if s and s.startswith("web-")]) >= 2, (srcs, str(out)[:200]))
    pod = kc("-n", NS, "get", "pod", "-l", "app=web", "-o", "jsonpath={.items[0].metadata.name}")
    code, d = rpc({"op": "k8s_debug", "namespace": NS, "name": pod, "image": IMG, "target": "app"})
    check("debug container starts", code == 200 and d["container"].startswith("debug-"), d)
    if code == 200:
        out = stream(A.hub, adm.cookie(), sid, {"kind": "k8s_pod_exec", "namespace": NS, "name": pod, "container": d["container"]}, sends=[{"t": "input", "b64": base64.b64encode(b"echo in-$((40+2))\n").decode()}], dur=4)
        text = b"".join(base64.b64decode(m["d"]["b64"]) for m in out if m.get("t") == "data" and "b64" in m["d"]).decode(errors="replace")
        check("and has a working shell", "in-42" in text, text)

    section("Background tasks")
    code, t = task("Delete two", [{"op": "k8s_delete", "group": "apps", "version": "v1", "resource": "statefulsets", "namespace": NS, "name": "db"}, {"op": "k8s_delete", "version": "v1", "resource": "configmaps", "namespace": NS, "name": "not-there"}])
    check("a task reports each failed step", t["state"] == "failed" and t["finished"] == 2 and len(t["errors"]) == 1 and "not-there" in t["errors"][0], t)
    check("and the others are done", "db" not in kc("-n", NS, "get", "sts", "-o", "name"))
    check("reading cannot be queued", task("x", [{"op": "k8s_overview"}])[0] == 400)
    node = kc("get", "nodes", "-o", "jsonpath={.items[0].metadata.name}")
    kc("-n", NS, "run", "loner", f"--image={IMG}", "--command", "--", "sleep", "999")
    wait(lambda: kc("-n", NS, "get", "pod", "loner", "-o", "jsonpath={.status.phase}") == "Running")
    code, d = rpc({"op": "k8s_drain", "name": node})
    check("drain refuses to lose a bare pod", code == 502 and "loner" in str(d) and "nothing was changed" in str(d), d)
    check("node is untouched", kc("get", "node", node, "-o", "jsonpath={.spec.unschedulable}") == "")
    check("system namespaces cannot be deleted", rpc({"op": "k8s_delete", "version": "v1", "resource": "namespaces", "name": "kube-system"})[0] == 502)

    if A.helm:
        section("Helm")
        with tempfile.TemporaryDirectory() as td:
            h = lambda *a: subprocess.run([A.helm, *a], capture_output=True, text=True, cwd=td)
            h("create", "c")
            base = ["-n", NS, "--set", "image.repository=" + IMG.rsplit(":", 1)[0], "--set", "image.tag=" + IMG.rsplit(":", 1)[1]]
            h("install", "rel", "./c", *base, "--set", "podAnnotations.pw=chart-secret")
            h("upgrade", "rel", "./c", *base, "--set", "replicaCount=2")
        code, d = rpc({"op": "helm_releases"})
        r = next((x for x in d["releases"] if x["name"] == "rel" and x["namespace"] == NS), None)
        check("release is listed", r and r["revision"] == 2 and r["revisions"] == 2 and r["chart"] == "c" and r["status"] == "deployed", d)
        code, d = rpc({"op": "helm_release", "namespace": NS, "name": "rel", "revision": 1})
        check("values need the reveal", code == 200 and "values" not in d and "chart-secret" not in json.dumps(d), d)
        code, d = rpc({"op": "helm_release", "namespace": NS, "name": "rel", "revision": 1, "reveal": True})
        check("and are right for that revision", "chart-secret" in d["values"] and "kind: Deployment" in d["manifest"], d)
        code, t = task("Roll back", [{"op": "helm_rollback", "namespace": NS, "name": "rel", "revision": 1}])
        check("helm rollback", t["state"] == "done" and kc("-n", NS, "get", "deploy", "rel-c", "-o", "jsonpath={.spec.replicas}") == "1", t)
        for bad in ({"chart": "./etc"}, {"chart": "x", "repo": "file:///etc"}, {"chart": "--post-renderer=sh", "repo": "https://x"}, {"chart": "x"}):
            check(f"install refuses {bad}", rpc({"op": "helm_install", "namespace": NS, "name": "bad", **bad})[0] == 502)
        code, t = task("Uninstall", [{"op": "helm_uninstall", "namespace": NS, "name": "rel"}])
        check("helm uninstall", t["state"] == "done" and "rel-c" not in kc("-n", NS, "get", "deploy", "-o", "name"), t)
        check("no temporary kubeconfig is left behind", not [x for x in os.listdir(tempfile.gettempdir()) if x.startswith("monitorlab-helm-")])

    section("Permissions")
    roles = {r["name"]: r["id"] for r in adm.get("/roles")[1]}
    users = {}
    for role in ("Viewer", "Operator"):
        em = f"k8s-{secrets.token_hex(3)}@e2e.local"
        code, u = adm.post("/users", {"email": em, "name": role, "role_id": roles[role], "password": "Viewer-Pass-12345", "must_change_password": False})
        c = Client(A.hub)
        c.login(em, "Viewer-Pass-12345")
        users[role] = (c, u["id"])
    v, op = users["Viewer"][0], users["Operator"][0]
    cases = [
        ({"op": "k8s_health"}, 200, 200),
        ({"op": "k8s_object", "version": "v1", "resource": "secrets", "namespace": NS, "name": "creds", "reveal": True}, 403, 403),
        ({"op": "k8s_apply", "yaml": "x", "dry_run": True}, 403, 403),
        ({"op": "k8s_delete", "version": "v1", "resource": "pods", "namespace": NS, "name": "x"}, 403, 403),
        ({"op": "helm_uninstall", "namespace": NS, "name": "x"}, 403, 403),
        ({"op": "k8s_drain", "name": "no-such-node-x"}, 403, 502),
        ({"op": "sql_login", "user": "x", "password": "y", "port": 1}, 403, 403),
    ]
    for req, cv, co in cases:
        got = (rpc(req, v)[0], rpc(req, op)[0])
        check(f"{req['op']} viewer/operator", got == (cv, co), got)
    check("a viewer sees hidden values only", rpc({"op": "k8s_object", "version": "v1", "resource": "configmaps", "namespace": NS, "name": "conf"}, v)[1]["hidden"] is True)
    check("tasks need the same permission", v.post(f"/servers/{sid}/tasks", {"label": "x", "steps": [cases[3][0]]})[0] == 403)
    check("tasks of others are not visible", v.get("/tasks")[1] == [])
    for t in ("/../secrets", "..", "a/b"):
        check(f"names cannot leave their path: {t}", rpc({"op": "k8s_object", "version": "v1", "resource": "pods", "namespace": NS, "name": t}, v)[0] == 502)

    if A.sql:
        sql_checks(v)
    for _, uid in users.values():
        adm.req("DELETE", f"/users/{uid}")


def audit():
    d = adm.get("/audit?limit=200")[1]
    return d if isinstance(d, list) else d.get("items") or d.get("entries") or d.get("rows") or []


def sql_checks(viewer):
    section("SQL Server")
    host, port = A.sql.split(":")
    L = {"op": "sql_login", "host": host, "port": int(port), "user": A.sql_user}
    code, d = rpc({**L, "password": "wrong-Pass-1"})
    check("wrong password is refused with the server's message", code == 502 and "18456" in str(d), d)
    code, d = rpc({**L, "password": A.sql_password})
    if not check("sign in with a SQL login", code == 200 and len(d["session"]) == 32 and "SQL Server" in d["info"]["version"], d):
        return
    S = d["session"]
    db = "mlab_e2e"
    q = lambda sql, database="master", ro=False, **k: rpc({"op": "sql_query", "session": S, "database": database, "sql": sql, "read_only": ro, **k})
    q(f"IF DB_ID('{db}') IS NOT NULL BEGIN ALTER DATABASE {db} SET SINGLE_USER WITH ROLLBACK IMMEDIATE; DROP DATABASE {db} END")
    code, d = q(f"CREATE DATABASE {db}")
    check("create database", code == 200, d)
    code, d = q("""CREATE SCHEMA sales
GO
CREATE TABLE sales.customer(id INT IDENTITY PRIMARY KEY, name NVARCHAR(50) NOT NULL, since DATETIME2(3) DEFAULT SYSDATETIME(), credit DECIMAL(18,4), big BIGINT, g UNIQUEIDENTIFIER, blob VARBINARY(10), ok BIT, d DATE, t TIME(0), dto DATETIMEOFFSET, x XML, m MONEY)
CREATE TABLE sales.orders(id INT PRIMARY KEY, customer_id INT NOT NULL CONSTRAINT fk_cust REFERENCES sales.customer(id) ON DELETE CASCADE)
CREATE INDEX ix_name ON sales.customer(name DESC) INCLUDE (credit)
GO
CREATE VIEW sales.v AS SELECT id, name FROM sales.customer
GO
CREATE PROCEDURE sales.p AS SELECT 42 AS answer""", db)
    check("a script with GO batches", code == 200, d)
    code, d = q("INSERT sales.customer(name, since, credit, big, g, blob, ok, d, t, dto, x, m) VALUES (N'Añjali ✓', '2026-01-02T03:04:05.678', 12345678901234.5678, 9223372036854775807, '6F9619FF-8B86-D011-B42D-00C04FC964FF', 0xBEEF, 1, '2026-02-03', '04:05:06', '2026-01-01T10:00:00+05:30', '<a/>', 19.99), (N'b', NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL)", db)
    check("rows affected", code == 200 and d["affected"] == 2, d)
    code, d = q("SELECT name, since, credit, big, g, blob, ok, d, t, dto, CAST(x AS NVARCHAR(50)) x, m FROM sales.customer ORDER BY id; SELECT 1 AS one", db, True)
    r = d["sets"][0]["rows"][0] if code == 200 else []
    check("every type arrives exactly", r[:11] == ["Añjali ✓", "2026-01-02 03:04:05.678", "12345678901234.5678", "9223372036854775807", "6F9619FF-8B86-D011-B42D-00C04FC964FF", "0xBEEF", 1, "2026-02-03", "04:05:06", "2026-01-01 10:00:00 +05:30", "<a/>"] and float(r[11]) == 19.99, r or d)
    check("NULLs are NULL and several results come back", code == 200 and d["sets"][0]["rows"][1][1:] == [None] * 11 and d["sets"][1]["rows"] == [[1]], d)
    code, d = q("DELETE FROM sales.customer", db, True)
    check("read-only refuses a delete", code == 502 and "DELETE" in str(d), d)
    check("nothing was deleted", q("SELECT COUNT(*) FROM sales.customer", db, True)[1]["sets"][0]["rows"] == [[2]])
    code, d = q("SELECT * FROM nope", db, True)
    check("errors carry the number and line", code == 502 and "Msg 208, line 1" in str(d), d)
    check("the session survives an error", q("SELECT 1", db, True)[0] == 200)
    code, d = q("SELECT TOP 5000 a.object_id FROM sys.all_columns a CROSS JOIN sys.all_columns b", db, True, max_rows=100)
    check("row limit", len(d["sets"][0]["rows"]) == 100 and d["sets"][0]["more"], d if code != 200 else "")
    t0 = time.time()
    code, d = q("SELECT a.object_id FROM sys.all_columns a CROSS JOIN sys.all_columns b", db, True, max_rows=100)
    check("a huge result is cut short", code == 200 and d["cut"] and time.time() - t0 < 20, (time.time() - t0, str(d)[:200]))
    t0 = time.time()
    code, d = q("WAITFOR DELAY '00:00:30'", db, False, timeout_secs=2)
    check("a slow query is stopped", code == 502 and "too long" in str(d) and time.time() - t0 < 8, d)
    check("and the session goes on", q("SELECT 1", db, True)[0] == 200)
    code, d = q("USE tempdb; SELECT 1", db)
    check("USE is followed", d.get("database") == "tempdb", d)
    code, d = q("BEGIN TRANSACTION; UPDATE sales.customer SET name = 'z'", db)
    check("an open transaction is reported", d.get("open_transactions") == 1, d)
    q("ROLLBACK", db)
    code, d = rpc({"op": "sql_databases", "session": S})
    row = next((x for x in d["databases"] if x["name"] == db), None)
    check("databases with size", code == 200 and row and row["data"] > 1e6 and row["state"] == "ONLINE" and not row["system"], row or d)
    code, d = rpc({"op": "sql_objects", "session": S, "database": db})
    types = {f"{o['schema']}.{o['name']}": o["type"] for o in d["objects"]}
    check("objects by type", types == {"sales.customer": "U", "sales.orders": "U", "sales.v": "V", "sales.p": "P"}, types)
    check("row counts and columns", next(o for o in d["objects"] if o["name"] == "customer")["rows"] == 2 and d["columns"]["sales.orders"] == ["id", "customer_id"], d["columns"])
    code, d = rpc({"op": "sql_object", "session": S, "database": db, "schema": "sales", "name": "customer"})
    c = {x["name"]: x for x in d["columns"]}
    check("columns", c["id"]["pk"] and c["id"]["identity"] and c["name"]["type"] == "nvarchar(50)" and not c["name"]["nullable"] and c["credit"]["type"] == "decimal(18,4)", c)
    check("indexes", any(i["name"] == "ix_name" and i["columns"] == "name DESC" and i["included"] == "credit" for i in d["indexes"]), d["indexes"])
    check("foreign keys", d["foreign_keys"][0]["name"] == "fk_cust" and d["foreign_keys"][0]["columns"] == "customer_id → id" and not d["foreign_keys"][0]["outgoing"], d["foreign_keys"])
    code, d = rpc({"op": "sql_object", "session": S, "database": db, "schema": "sales", "name": "p"})
    check("procedure source", "SELECT 42" in d["definition"], d)
    check("activity", rpc({"op": "sql_activity", "session": S})[0] == 200)
    q("CREATE LOGIN e2e_tmp WITH PASSWORD = 'Aud1t-Leak-Check!'")
    q("DROP LOGIN e2e_tmp")
    log = json.dumps(audit())
    check("queries are audited, passwords and sessions are not", "CREATE LOGIN e2e_tmp" in log and "Aud1t-Leak" not in log and A.sql_password not in log and S not in log)
    check("a viewer cannot use the session", rpc({"op": "sql_query", "session": S, "database": "master", "sql": "SELECT 1"}, viewer)[0] == 403)
    q(f"ALTER DATABASE {db} SET SINGLE_USER WITH ROLLBACK IMMEDIATE; DROP DATABASE {db}")
    rpc({"op": "sql_logout", "session": S})
    code, d = q("SELECT 1")
    check("signed out", code == 502 and "sql_session_expired" in str(d), d)


try:
    main()
finally:
    section("Cleanup")
    kc("delete", "ns", NS, "--ignore-not-found", "--wait=false", ok=False)
bad = [n for n, ok in RESULTS if not ok]
print(f"\n{len(RESULTS) - len(bad)}/{len(RESULTS)} checks passed" + ("" if not bad else "\nFAILED:\n  " + "\n  ".join(bad)))
sys.exit(1 if bad else 0)
