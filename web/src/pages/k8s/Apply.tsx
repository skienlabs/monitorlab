import { useState } from "react";
import { ChevronDown, ChevronRight, X } from "lucide-react";
import { rpc } from "../../api";
import { CodeEditor } from "../../components/CodeEditor";
import { REFRESH, Spinner, useToast } from "../../components/ui";
import { ApplyResult, Drawer } from "./object";
import { plural } from "../../format";

const T: Record<string, string> = {
  "Deployment and service": `apiVersion: apps/v1
kind: Deployment
metadata:
  name: my-app
spec:
  replicas: 2
  selector:
    matchLabels:
      app: my-app
  template:
    metadata:
      labels:
        app: my-app
    spec:
      containers:
        - name: my-app
          image: nginx:1.27
          ports:
            - containerPort: 80
          resources:
            requests:
              cpu: 50m
              memory: 64Mi
            limits:
              memory: 128Mi
          readinessProbe:
            httpGet:
              path: /
              port: 80
---
apiVersion: v1
kind: Service
metadata:
  name: my-app
spec:
  selector:
    app: my-app
  ports:
    - port: 80
      targetPort: 80
`,
  Ingress: `apiVersion: networking.k8s.io/v1
kind: Ingress
metadata:
  name: my-app
spec:
  rules:
    - host: app.example.com
      http:
        paths:
          - path: /
            pathType: Prefix
            backend:
              service:
                name: my-app
                port:
                  number: 80
  tls:
    - hosts:
        - app.example.com
      secretName: my-app-tls
`,
  CronJob: `apiVersion: batch/v1
kind: CronJob
metadata:
  name: nightly
spec:
  schedule: "0 2 * * *"
  timeZone: Asia/Kolkata
  concurrencyPolicy: Forbid
  jobTemplate:
    spec:
      backoffLimit: 2
      template:
        spec:
          restartPolicy: Never
          containers:
            - name: nightly
              image: busybox:1.36
              command: ["sh", "-c", "echo hello"]
`,
  ConfigMap: `apiVersion: v1
kind: ConfigMap
metadata:
  name: my-config
data:
  LOG_LEVEL: info
`,
  Secret: `apiVersion: v1
kind: Secret
metadata:
  name: my-secret
stringData:
  password: change-me
`,
  "Volume claim": `apiVersion: v1
kind: PersistentVolumeClaim
metadata:
  name: my-data
spec:
  accessModes:
    - ReadWriteOnce
  resources:
    requests:
      storage: 5Gi
`,
  Autoscaler: `apiVersion: autoscaling/v2
kind: HorizontalPodAutoscaler
metadata:
  name: my-app
spec:
  scaleTargetRef:
    apiVersion: apps/v1
    kind: Deployment
    name: my-app
  minReplicas: 2
  maxReplicas: 6
  metrics:
    - type: Resource
      resource:
        name: cpu
        target:
          type: Utilization
          averageUtilization: 75
`,
  "Disruption budget": `apiVersion: policy/v1
kind: PodDisruptionBudget
metadata:
  name: my-app
spec:
  minAvailable: 1
  selector:
    matchLabels:
      app: my-app
`,
  Namespace: `apiVersion: v1
kind: Namespace
metadata:
  name: my-namespace
`,
};

function Result({ r, dry }: { r: ApplyResult; dry: boolean }) {
  const [open, setOpen] = useState(false);
  const diff = r.action === "updated" || r.action === "created";
  return (
    <div style={{ borderTop: "1px solid var(--outline-soft)" }}>
      <button className="row" style={{ width: "100%", background: "none", border: 0, font: "inherit", color: "inherit", padding: "8px 0", cursor: diff ? "pointer" : "default", textAlign: "left" }} onClick={() => diff && setOpen((o) => !o)}>
        {diff ? open ? <ChevronDown size={16} /> : <ChevronRight size={16} /> : <span style={{ width: 16 }} />}
        <span className="grow" style={{ overflowWrap: "anywhere" }}>{r.kind} <b>{r.name}</b>{r.namespace ? <span className="muted"> in {r.namespace}</span> : null}{r.note && <span className="small faint">, {r.note}</span>}</span>
        <span className={`chip ${r.action === "failed" ? "crit" : r.action === "created" ? "good" : r.action === "updated" ? "info" : ""}`}>{dry && r.action !== "failed" ? { created: "new", updated: "will change", unchanged: "no change" }[r.action] : r.action}</span>
      </button>
      {r.error && <div className="small" style={{ color: "var(--crit-text)", padding: "0 0 10px 24px", overflowWrap: "anywhere" }}>{r.error}</div>}
      {open && <div style={{ paddingBottom: 10 }}><CodeEditor lang="yaml" value={r.after ?? ""} original={r.before ?? ""} readOnly height="300px" label={`Changes to ${r.name}`} /></div>}
    </div>
  );
}

/** Paste or write YAML, check it against the cluster, then apply it. */
export function ApplyDrawer({ serverId, ns, namespaces, onClose }: { serverId: string; ns: string; namespaces: string[]; onClose: () => void }) {
  const [text, setText] = useState("");
  const [into, setInto] = useState(ns || "default");
  const [res, setRes] = useState<{ results: ApplyResult[]; failed: number; dry_run: boolean } | null>(null);
  const [force, setForce] = useState(false);
  const [busy, setBusy] = useState<null | "check" | "apply">(null);
  const [err, setErr] = useState<string | null>(null);
  const toast = useToast();
  const conflict = res?.results.some((r) => r.conflict) ?? false;
  const checked = !!res?.dry_run && res.failed === 0;
  const run = async (dry: boolean) => {
    setBusy(dry ? "check" : "apply");
    setErr(null);
    try {
      const r = await rpc(serverId, { op: "k8s_apply", yaml: text, namespace: into, dry_run: dry, force });
      setRes(r);
      if (!dry) {
        window.dispatchEvent(new Event(REFRESH));
        if (r.failed === 0) {
          toast(`${plural(r.results.length, "object")} applied`);
          onClose();
        }
      }
    } catch (e: any) {
      setErr(e.message);
      setRes(null);
    } finally {
      setBusy(null);
    }
  };
  return (
    <Drawer onClose={onClose} guard={() => !text.trim() || window.confirm("Close and discard this text?")}>
      <div className="drawer-head">
        <div className="grow">
          <h2>Apply YAML</h2>
          <div className="small muted">Several documents can be separated by ---. Existing objects are updated.</div>
        </div>
        <button className="icon-btn sm" aria-label="Close" onClick={() => (!text.trim() || window.confirm("Close and discard this text?")) && onClose()}><X size={18} /></button>
      </div>
      <div className="drawer-body">
        <div className="row wrap" style={{ gap: 10 }}>
          <select className="select" style={{ width: 220 }} value="" aria-label="Insert a template" onChange={(e) => { const t = T[e.target.value]; if (t) { setText((x) => (x.trim() ? `${x.trimEnd()}\n---\n${t}` : t)); setRes(null); } }}>
            <option value="">Insert a template…</option>
            {Object.keys(T).map((k) => <option key={k}>{k}</option>)}
          </select>
          <label className="row small muted" style={{ gap: 8 }}>
            Namespace when none is given
            <select className="select" style={{ width: 190 }} value={into} onChange={(e) => { setInto(e.target.value); setRes(null); }}>
              {[...new Set([into, ...namespaces])].map((n) => <option key={n}>{n}</option>)}
            </select>
          </label>
        </div>
        <CodeEditor lang="yaml" value={text} onChange={(v) => { setText(v); setRes(null); setErr(null); }} height={res || err ? "38vh" : "calc(100vh - 210px)"} />
        {err && <div className="banner crit" style={{ whiteSpace: "pre-wrap" }}>{err}</div>}
        {res && (
          <div>
            <div className="small muted" style={{ marginBottom: 6 }}>{res.dry_run ? (res.failed ? "The cluster would refuse some of this:" : "Checked by the cluster. Nothing has been changed yet:") : "Result:"}</div>
            {res.results.map((r, i) => <Result key={i} r={r} dry={res.dry_run} />)}
          </div>
        )}
        {conflict && (
          <label className="check small"><input type="checkbox" checked={force} onChange={(e) => { setForce(e.target.checked); setRes(null); }} /> Take over the fields managed by another tool (it may change them back)</label>
        )}
      </div>
      <div className="drawer-foot">
        <span className="grow" />
        <button className="btn outlined" disabled={!text.trim() || !!busy} onClick={() => run(true)}>{busy === "check" && <Spinner />} Check</button>
        <button className="btn filled" disabled={!checked || !!busy} title={checked ? undefined : "Check it first"} onClick={() => run(false)}>{busy === "apply" && <Spinner />} Apply</button>
      </div>
    </Drawer>
  );
}
