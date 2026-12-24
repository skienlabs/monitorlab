import { Link } from "react-router-dom";
import { Scale } from "lucide-react";
import { useMemo, useState } from "react";
import { api } from "../../api";
import type { Server } from "../../types";
import { CopyButton, Empty, ErrorBanner, Loading, SearchBox, Seg, Sorted, usePoll } from "../../components/ui";
import { bytes } from "../../format";
import { Toolbar } from "../DockerTabs";
import { cores, workloadPath } from "../K8sTab";

interface W {
  namespace: string;
  name: string;
  kind: string;
  pods: number;
  cpu_req: number;
  cpu_lim: number;
  mem_req: number;
  mem_lim: number;
  oom: boolean;
  hours?: number;
  cpu_p95?: number;
  cpu_max?: number;
  mem_max?: number;
  cpu_suggest?: number;
  mem_suggest?: number;
}
const KEY: Record<string, string> = { Deployment: "deployment", StatefulSet: "stateful_set", DaemonSet: "daemon_set" };
const mi = (b: number) => `${Math.round(b / 1048576)}Mi`;

/** too little | too much (only after a full day of data) | fits | not set */
function verdict(have: number, want: number | undefined, hours = 0): "low" | "high" | "ok" | "none" {
  if (want == null) return "ok";
  if (!have) return "none";
  return have < want * 0.8 ? "low" : have > want * 2 && hours >= 24 ? "high" : "ok";
}

export function Sizing({ s, ns }: { s: Server; ns: string }) {
  const { data, error, loading, reload } = usePoll(() => api<{ workloads: W[]; metrics_available: boolean }>(`/servers/${s.id}/k8s/sizing`), [s.id], 300_000);
  const [q, setQ] = useState("");
  const [f, setF] = useState<"all" | "off">("off");
  const all = useMemo(() => (data?.workloads ?? []).filter((w) => !ns || w.namespace === ns).map((w) => ({ ...w, c: verdict(w.cpu_req, w.cpu_suggest, w.hours), m: verdict(w.mem_req || w.mem_lim, w.mem_suggest, w.hours) })), [data, ns]);
  if (error && !data) return <ErrorBanner error={error} onRetry={reload} />;
  if (!data) return <Loading />;
  const off = (w: (typeof all)[number]) => w.oom || w.c !== "ok" || w.m !== "ok";
  const n = q.trim().toLowerCase();
  const list = all.filter((w) => (f === "off" ? off(w) : true)).filter((w) => !n || `${w.namespace}/${w.name}`.includes(n));
  const over = all.reduce((a, w) => ({ cpu: a.cpu + (w.c === "high" ? (w.cpu_req - w.cpu_suggest!) * w.pods : 0), mem: a.mem + (w.m === "high" && w.mem_req ? (w.mem_req - w.mem_suggest!) * w.pods : 0) }), { cpu: 0, mem: 0 });
  const least = Math.min(...all.map((w) => w.hours ?? 0));
  const cell = (have: string, v: string, want: string | null) => (
    <>
      <span className="tnum">{have}</span>{" "}
      {want && v !== "ok" && <span className="nowrap" style={{ color: v === "low" ? "var(--crit-text)" : v === "none" ? "var(--warn-text)" : "var(--text-2)" }}>→ <b className="tnum">{want}</b></span>}
    </>
  );
  return (
    <div>
      <Toolbar onRefresh={reload} loading={loading}>
        <SearchBox value={q} onChange={setQ} placeholder="Filter workloads" />
        <Seg value={f} onChange={setF} options={[{ value: "off", label: `Worth changing ${all.filter(off).length}` }, { value: "all", label: `All ${all.length}` }]} />
      </Toolbar>
      {!data.metrics_available && <div className="banner warn" style={{ marginBottom: 12 }}>There are no usage figures: metrics-server is not running in this cluster.</div>}
      <p className="small muted" style={{ margin: "0 0 12px", maxWidth: 820 }}>
        What each pod reserves, compared with what pods of that workload really used in the last 7 days. CPU suggestion: 95% of the time it needed less, plus 15%. Memory: the highest use seen, plus 20%.
        {over.cpu > 50 || over.mem > 64 * 1048576 ? <> Reserved but not needed right now: <b style={{ color: "var(--text)" }}>{cores(over.cpu)} CPU and {bytes(over.mem)} memory</b>.</> : null}
        {least < 24 && all.length > 0 ? " Workloads with less than a day of data are never called too big, and their suggestions are a first guess." : ""}
      </p>
      <div className="card table-wrap">
        {list.length === 0 ? <Empty icon={<Scale size={26} />} title={f === "off" ? "Every workload is sized sensibly" : "No workloads"} /> : (
          <Sorted rows={list} acc={{ name: (w) => w.name, cu: (w) => w.cpu_p95, cr: (w) => w.cpu_req, mu: (w) => w.mem_max, mr: (w) => w.mem_req, h: (w) => w.hours }}>{(S) => (
            <table className="table">
              <thead><tr>{S.th("name", "Workload")}{S.th("cu", "CPU used (95%)", "num")}{S.th("cr", "CPU request", "num")}{S.th("mu", "Memory used (highest)", "num")}{S.th("mr", "Memory request", "num")}<th className="num">Memory limit</th>{S.th("h", "Data", "num")}<th /></tr></thead>
              <tbody>
                {S.rows.map((w) => (
                  <tr key={`${w.namespace}/${w.name}`}>
                    <td>{KEY[w.kind] ? <Link to={workloadPath(s.id, KEY[w.kind], w.namespace, w.name)} style={{ fontWeight: 550 }}>{w.name}</Link> : <b>{w.name}</b>}{w.oom && <span className="chip crit" style={{ marginLeft: 6 }}>ran out of memory</span>}<div className="small faint">{w.namespace}, {w.pods} pod{w.pods === 1 ? "" : "s"}</div></td>
                    <td className="num small tnum">{w.cpu_p95 != null ? cores(w.cpu_p95) : "—"}</td>
                    <td className="num small">{cell(w.cpu_req ? cores(w.cpu_req) : "none", w.c, w.cpu_suggest ? cores(w.cpu_suggest) : null)}</td>
                    <td className="num small tnum">{w.mem_max != null ? bytes(w.mem_max) : "—"}</td>
                    <td className="num small">{cell(w.mem_req ? bytes(w.mem_req, 0) : "none", w.m, w.mem_suggest ? bytes(w.mem_suggest, 0) : null)}</td>
                    <td className="num small tnum">{w.mem_lim ? bytes(w.mem_lim, 0) : "none"}</td>
                    <td className="num small faint nowrap">{w.hours == null ? "none yet" : w.hours >= 48 ? `${Math.round(w.hours / 24)} days` : `${Math.max(1, Math.round(w.hours))} h`}</td>
                    <td className="actions">{w.cpu_suggest && w.mem_suggest ? <CopyButton label="Copy as YAML" text={`resources:\n  requests:\n    cpu: ${Math.round(w.cpu_suggest)}m\n    memory: ${mi(w.mem_suggest)}\n  limits:\n    memory: ${mi(w.mem_suggest)}\n`} /> : null}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}</Sorted>
        )}
      </div>
      <p className="small faint">Figures are per pod. For pods with several containers, divide them by hand.</p>
    </div>
  );
}
