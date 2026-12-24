import { useState } from "react";
import { Eye, Plus, RotateCcw, Trash2, X } from "lucide-react";
import { rpc } from "../../api";
import { useAuth } from "../../auth";
import type { Server } from "../../types";
import { startTask } from "../../tasks";
import { CodeEditor } from "../../components/CodeEditor";
import { Dialog, Empty, ErrorBanner, Loading, SearchBox, Sorted, useConfirm, usePoll } from "../../components/ui";
import { BrandIcon } from "../../components/OsIcon";
import { ago, dateTime } from "../../format";
import { Toolbar } from "../DockerTabs";
import { Drawer } from "./object";

interface Rel {
  namespace: string;
  name: string;
  revision: number;
  revisions: number;
  status: string;
  chart: string;
  version: string;
  app_version: string;
  description: string;
  updated: number;
}
interface Detail {
  namespace: string;
  name: string;
  revision: number;
  status: string;
  chart: { name: string; version: string; app_version: string; description: string; home: string };
  notes: string;
  history: { revision: number; status: string; chart: string; app_version: string; updated: number; description: string }[];
  values?: string;
  defaults?: string;
  manifest?: string;
  can_manage: boolean;
}

const Status = ({ s }: { s: string }) => <span className={`chip ${s === "deployed" ? "good" : s === "failed" ? "crit" : s.startsWith("pending") ? "warn" : ""}`}>{s}</span>;

export function Helm({ s, ns, namespaces }: { s: Server; ns: string; namespaces: string[] }) {
  const { can } = useAuth();
  const [q, setQ] = useState("");
  const [sel, setSel] = useState<Rel | null>(null);
  const [add, setAdd] = useState<Partial<Rel> | null>(null);
  const { data, error, loading, reload } = usePoll(() => rpc<{ releases: Rel[]; can_manage: boolean }>(s.id, { op: "helm_releases" }), [s.id], 60_000);
  if (error && !data) return <ErrorBanner error={error} onRetry={reload} />;
  if (!data) return <Loading />;
  const n = q.trim().toLowerCase();
  const list = data.releases.filter((r) => (!ns || r.namespace === ns) && (!n || `${r.name} ${r.chart}`.toLowerCase().includes(n)));
  const manage = data.can_manage && can("k8s.edit");
  return (
    <div>
      <Toolbar onRefresh={reload} loading={loading}>
        <SearchBox value={q} onChange={setQ} placeholder="Release or chart" />
        {manage && <button className="btn sm outlined" onClick={() => setAdd({})}><Plus size={16} /> Install chart</button>}
        {!data.can_manage && can("k8s.edit") && <span className="small muted">Install helm on this server to roll back, uninstall and install from here.</span>}
      </Toolbar>
      <div className="card table-wrap">
        {list.length === 0 ? <Empty icon={<BrandIcon brand="kubernetes" size={28} />} title="No Helm releases" /> : (
          <Sorted rows={list} acc={{ name: (r) => r.name, chart: (r) => r.chart, app: (r) => r.app_version, rev: (r) => r.revision, status: (r) => r.status, updated: (r) => r.updated }}>{(S) => (
            <table className="table">
              <thead><tr>{S.th("name", "Release")}{S.th("status", "Status")}{S.th("chart", "Chart")}{S.th("app", "App version")}{S.th("rev", "Revision", "num")}{S.th("updated", "Updated")}</tr></thead>
              <tbody>
                {S.rows.map((r) => (
                  <tr key={`${r.namespace}/${r.name}`} style={{ cursor: "pointer" }} onClick={() => setSel(r)}>
                    <td><div style={{ fontWeight: 550 }}>{r.name}</div><div className="small faint">{r.namespace}</div></td>
                    <td><Status s={r.status} /></td>
                    <td className="small">{r.chart} {r.version}</td>
                    <td className="small">{r.app_version || "—"}</td>
                    <td className="num tnum small">{r.revision}</td>
                    <td className="small muted">{ago(r.updated)}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}</Sorted>
        )}
      </div>
      {sel && <Release s={s} r={sel} manage={manage} onClose={() => setSel(null)} onUpgrade={() => { setAdd(sel); setSel(null); }} />}
      {add && <Install s={s} r={add} namespaces={namespaces} onClose={() => setAdd(null)} />}
    </div>
  );
}

function Release({ s, r, manage, onClose, onUpgrade }: { s: Server; r: Rel; manage: boolean; onClose: () => void; onUpgrade: () => void }) {
  const { can } = useAuth();
  const confirm = useConfirm();
  const [rev, setRev] = useState<number | undefined>(undefined);
  const [reveal, setReveal] = useState(false);
  const [tab, setTab] = useState<"history" | "values" | "manifest" | "notes">("history");
  const { data, error, reload } = usePoll(() => rpc<Detail>(s.id, { op: "helm_release", namespace: r.namespace, name: r.name, revision: rev, reveal }), [s.id, r.namespace, r.name, rev, reveal]);
  const latest = data?.history[0]?.revision;
  const back = (n: number) =>
    confirm({
      title: `Roll ${r.name} back to revision ${n}?`,
      body: "Helm restores the chart and values of that revision as a new revision. Data in volumes is not changed.",
      confirm: "Roll back",
      background: () => { onClose(); return { serverId: s.id, label: `Roll back ${r.name} to revision ${n}`, steps: [{ op: "helm_rollback", namespace: r.namespace, name: r.name, revision: n }] }; },
    });
  return (
    <Drawer onClose={onClose}>
      <div className="drawer-head">
        <div className="grow">
          <h2>{r.name}</h2>
          <div className="small muted">{data ? `${data.chart.name} ${data.chart.version}${data.chart.app_version ? `, app ${data.chart.app_version}` : ""}` : r.chart} in {r.namespace}</div>
          {data?.chart.description && <div className="small faint" style={{ marginTop: 2 }}>{data.chart.description}</div>}
        </div>
        {manage && (
          <>
            <button className="btn sm outlined" onClick={onUpgrade}>Upgrade</button>
            <button className="btn sm danger-text" onClick={() => confirm({ title: `Uninstall ${r.name}?`, body: "Deletes everything the chart created in the cluster. Volume claims of stateful sets are usually kept.", confirm: "Uninstall", danger: true, typeToConfirm: r.name, background: () => { onClose(); return { serverId: s.id, label: `Uninstall ${r.name}`, steps: [{ op: "helm_uninstall", namespace: r.namespace, name: r.name }] }; } })}><Trash2 size={15} /> Uninstall</button>
          </>
        )}
        <button className="icon-btn sm" aria-label="Close" onClick={onClose}><X size={18} /></button>
      </div>
      <div className="tabs">
        {(["history", "values", "manifest", "notes"] as const).map((t) => <button key={t} className={tab === t ? "on" : ""} onClick={() => setTab(t)}>{t[0].toUpperCase() + t.slice(1)}</button>)}
      </div>
      <div className="drawer-body" style={{ paddingTop: 12 }}>
        {error && !data && <ErrorBanner error={error} onRetry={reload} />}
        {!data && !error && <Loading />}
        {data && tab === "history" && (
          <table className="table">
            <thead><tr><th className="num">Revision</th><th>Status</th><th>Chart</th><th>When</th><th>Note</th><th /></tr></thead>
            <tbody>
              {data.history.map((h) => (
                <tr key={h.revision}>
                  <td className="num tnum">{h.revision}</td>
                  <td><Status s={h.status} /></td>
                  <td className="small">{h.chart}</td>
                  <td className="small muted" title={dateTime(h.updated)}>{ago(h.updated)}</td>
                  <td className="small">{h.description}</td>
                  <td className="actions">{manage && h.revision !== latest && <button className="btn sm" onClick={() => back(h.revision)}><RotateCcw size={14} /> Roll back</button>}</td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
        {data && (tab === "values" || tab === "manifest") && (
          <>
            <div className="row wrap" style={{ gap: 10 }}>
              <select className="select" style={{ width: 170 }} value={rev ?? latest} onChange={(e) => setRev(Number(e.target.value))} aria-label="Revision">{data.history.map((h) => <option key={h.revision} value={h.revision}>Revision {h.revision}</option>)}</select>
              {!reveal && (can("k8s.secrets") ? <button className="btn sm outlined" onClick={() => setReveal(true)}><Eye size={15} /> Show</button> : null)}
              {!reveal && <span className="small muted">{can("k8s.secrets") ? "Can contain passwords. Showing it is recorded in the audit log." : "Can contain passwords. Ask an administrator for the permission to view secrets."}</span>}
            </div>
            {reveal && data.manifest != null && (tab === "values" && !data.values ? <div className="small muted">Installed with the chart's default values only.</div> : <CodeEditor key={tab + data.revision} lang="yaml" readOnly value={(tab === "values" ? data.values : data.manifest) ?? ""} height="calc(100vh - 240px)" />)}
          </>
        )}
        {data && tab === "notes" && (data.notes ? <pre className="code-block" style={{ margin: 0 }}>{data.notes.trim()}</pre> : <div className="small muted">This chart has no notes.</div>)}
      </div>
    </Drawer>
  );
}

function Install({ s, r, namespaces, onClose }: { s: Server; r: Partial<Rel>; namespaces: string[]; onClose: () => void }) {
  const up = !!r.name;
  const [name, setName] = useState(r.name ?? "");
  const [ns, setNs] = useState(r.namespace ?? "default");
  const [chart, setChart] = useState(r.chart ?? "");
  const [repo, setRepo] = useState("");
  const [version, setVersion] = useState("");
  const [values, setValues] = useState("");
  const [err, setErr] = useState<string | null>(null);
  const { can } = useAuth();
  const remote = /^(oci|https?):\/\//.test(chart);
  const ok = name.trim() && ns.trim() && chart.trim() && (remote || repo.trim());
  const load = () => rpc<Detail>(s.id, { op: "helm_release", namespace: r.namespace, name: r.name, reveal: true }).then((d) => setValues(d.values || "# no values were set\n"), (e) => setErr(e.message));
  const go = () => startTask({ serverId: s.id, label: `${up ? "Upgrade" : "Install"} ${name}`, steps: [{ op: "helm_install", namespace: ns.trim(), name: name.trim(), chart: chart.trim(), repo: repo.trim(), version: version.trim(), values }] }).then(onClose, (e) => setErr(e.message));
  return (
    <Dialog wide title={up ? `Upgrade ${r.name}` : "Install a chart"} onClose={onClose} footer={<><button className="btn" onClick={onClose}>Cancel</button><button className="btn filled" disabled={!ok} onClick={go}>{up ? "Upgrade" : "Install"}</button></>}>
      <div className="form-grid">
        <div className="field"><label htmlFor="hn">Release name</label><input id="hn" className="input" value={name} disabled={up} autoFocus={!up} onChange={(e) => setName(e.target.value)} placeholder="my-app" /></div>
        <div className="field"><label htmlFor="hs">Namespace</label><input id="hs" className="input" list="nslist" value={ns} disabled={up} onChange={(e) => setNs(e.target.value)} /><datalist id="nslist">{namespaces.map((n) => <option key={n} value={n} />)}</datalist></div>
        <div className="field"><label htmlFor="hc">Chart</label><input id="hc" className="input" value={chart} onChange={(e) => setChart(e.target.value)} placeholder="grafana, or oci://ghcr.io/org/chart" /></div>
        <div className="field"><label htmlFor="hr">Repository address</label><input id="hr" className="input" value={repo} disabled={remote} onChange={(e) => setRepo(e.target.value)} placeholder="https://grafana.github.io/helm-charts" /></div>
        <div className="field"><label htmlFor="hv">Version</label><input id="hv" className="input" value={version} onChange={(e) => setVersion(e.target.value)} placeholder="newest" /></div>
      </div>
      <div className="field">
        <div className="row"><label className="grow">Values (YAML)</label>{up && can("k8s.secrets") && <button className="btn sm" onClick={load}>Load current values</button>}</div>
        <CodeEditor lang="yaml" value={values} onChange={setValues} height="260px" label="Values" />
        {up && <span className="hint" style={{ color: "var(--warn-text)" }}>These replace the values set before. Load the current ones first, otherwise they fall back to the chart's defaults.</span>}
      </div>
      {err && <div className="banner crit">{err}</div>}
    </Dialog>
  );
}
