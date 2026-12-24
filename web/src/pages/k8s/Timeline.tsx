import { useMemo, useState } from "react";
import { Link } from "react-router-dom";
import { History } from "lucide-react";
import { api } from "../../api";
import { Empty, ErrorBanner, Loading, SearchBox, Seg, usePoll } from "../../components/ui";
import { Toolbar } from "../DockerTabs";
import { podPath, workloadPath } from "../K8sTab";
import { refOf, useObject } from "./object";

interface Change {
  ts: number;
  kind: "change" | "problem" | "recovered" | "created" | "deleted";
  namespace: string;
  object: string;
  name: string;
  title: string;
  detail: string;
}

const KEY: Record<string, string> = { Deployment: "deployment", StatefulSet: "stateful_set", DaemonSet: "daemon_set" };

/** What changed and what broke, kept for 30 days. */
export function Timeline({ serverId, ns, workload }: { serverId: string; ns: string; workload?: string }) {
  const [days, setDays] = useState<"1" | "7" | "30">("7");
  const [f, setF] = useState<"all" | "change" | "problem">("all");
  const [q, setQ] = useState("");
  const show = useObject();
  const p = new URLSearchParams({ days });
  if (ns) p.set("namespace", ns);
  if (workload) p.set("workload", workload);
  const { data, error, loading, reload } = usePoll(() => api<Change[]>(`/servers/${serverId}/k8s/timeline?${p}`), [serverId, p.toString()], 20_000);
  const daysList = useMemo(() => {
    const n = q.trim().toLowerCase();
    const m = new Map<string, Change[]>();
    for (const c of data ?? []) {
      if (f === "change" && c.kind !== "change") continue;
      if (f === "problem" && c.kind !== "problem" && c.kind !== "recovered") continue;
      if (n && !`${c.namespace} ${c.name} ${c.title} ${c.detail}`.toLowerCase().includes(n)) continue;
      const d = new Date(c.ts).toLocaleDateString(undefined, { weekday: "long", day: "numeric", month: "long" });
      m.set(d, [...(m.get(d) ?? []), c]);
    }
    return [...m];
  }, [data, f, q]);
  if (error && !data) return <ErrorBanner error={error} onRetry={reload} />;
  if (!data) return <Loading />;
  return (
    <div>
      <Toolbar onRefresh={reload} loading={loading}>
        <SearchBox value={q} onChange={setQ} placeholder="Name, image or text" />
        <Seg value={f} onChange={setF} options={[{ value: "all", label: "Everything" }, { value: "change", label: "Changes" }, { value: "problem", label: "Problems" }]} />
        <Seg value={days} onChange={setDays} options={[{ value: "1", label: "24 h" }, { value: "7", label: "7 days" }, { value: "30", label: "30 days" }]} />
      </Toolbar>
      {daysList.length === 0 ? (
        <Empty icon={<History size={26} />} title="Nothing recorded for this selection">MonitorLab looks at the cluster every 30 seconds and notes new images, scaling, restarts, crashes and nodes coming and going. It starts from the moment the agent is updated.</Empty>
      ) : (
        <div className="tl">
          {daysList.map(([d, l]) => (
            <div key={d}>
              <div className="tl-day">{d}</div>
              {l.map((c, i) => (
                <div key={i} className="tl-row">
                  <time title={new Date(c.ts).toLocaleString()}>{new Date(c.ts).toLocaleTimeString(undefined, { hour: "2-digit", minute: "2-digit", hour12: false })}</time>
                  <div className="ln"><i className={c.kind} title={c.kind} /></div>
                  <div className="bd">
                    <div>
                      {c.object === "Pod" ? <Link to={podPath(serverId, c.namespace, c.name)} style={{ fontWeight: 600 }}>{c.name}</Link>
                        : KEY[c.object] ? <Link to={workloadPath(serverId, KEY[c.object], c.namespace, c.name)} style={{ fontWeight: 600 }}>{c.name}</Link>
                        : c.object === "Node" ? <Link to={`/servers/${serverId}/k8s-nodes/${encodeURIComponent(c.name)}`} style={{ fontWeight: 600 }}>{c.name}</Link>
                        : <button className="lnk" onClick={() => show(refOf(c.object, c.namespace, c.name))}>{c.name}</button>}
                      {": "}{c.title}
                      <span className="faint small"> {c.object}{c.namespace ? ` in ${c.namespace}` : ""}</span>
                    </div>
                    {c.detail && <div className="dt">{c.detail}</div>}
                  </div>
                </div>
              ))}
            </div>
          ))}
        </div>
      )}
    </div>
  );
}
