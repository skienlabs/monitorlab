import { useMemo, useState } from "react";
import { Link } from "react-router-dom";
import { ChevronDown, CircleCheck } from "lucide-react";
import { rpc } from "../../api";
import type { Server } from "../../types";
import { Empty, ErrorBanner, Loading, Seg, useLocalStorage, usePoll } from "../../components/ui";
import { ago, plural } from "../../format";
import { Toolbar } from "../DockerTabs";
import { podPath } from "../K8sTab";
import { refOf, useObject } from "./object";

interface Finding {
  severity: "critical" | "warning" | "info";
  category: string;
  rule: string;
  title: string;
  fix: string;
  kind: string;
  namespace: string;
  name: string;
  detail: string;
}

export function Health({ s, ns }: { s: Server; ns: string }) {
  const { data, error, loading, reload } = usePoll(() => rpc<{ findings: Finding[]; checked: number; skipped: string[]; at: number }>(s.id, { op: "k8s_health", namespace: ns || undefined }), [s.id, ns], 60_000);
  const [sev, setSev] = useLocalStorage<"problems" | "all">("monitorlab.k8s.health", "problems");
  const [open, setOpen] = useState<Set<string>>(new Set());
  const show = useObject();
  const groups = useMemo(() => {
    const m = new Map<string, Finding[]>();
    for (const f of data?.findings ?? []) {
      if (sev === "problems" && f.severity === "info") continue;
      const k = f.rule + f.severity;
      m.set(k, [...(m.get(k) ?? []), f]);
    }
    return [...m];
  }, [data, sev]);
  if (error && !data) return <ErrorBanner error={error} onRetry={reload} />;
  if (!data) return <Loading label="Checking the cluster…" />;
  const n = (x: Finding["severity"]) => data.findings.filter((f) => f.severity === x).length;
  return (
    <div>
      <Toolbar onRefresh={reload} loading={loading}>
        <Seg value={sev} onChange={setSev} options={[{ value: "problems", label: `Problems ${n("critical") + n("warning")}` }, { value: "all", label: `With suggestions ${data.findings.length}` }]} />
        <span className="small muted">{data.checked} objects checked {ago(data.at)}{data.skipped.length ? `. No access to: ${data.skipped.join(", ")}` : ""}</span>
      </Toolbar>
      <div className="card">
        {groups.length === 0 ? <Empty icon={<CircleCheck size={28} color="var(--good)" />} title="No problems found">{n("info") > 0 ? `${plural(n("info"), "suggestion")} can be shown above.` : `All ${data.checked} objects look fine.`}</Empty> : groups.map(([k, l]) => {
          const f = l[0];
          // Failures open by themselves: those are what someone came here for.
          const on = open.has(k) !== (f.severity === "critical" && l.length <= 6);
          return (
            <div key={k} className="finding">
              <button onClick={() => setOpen((o) => { const x = new Set(o); x.has(k) ? x.delete(k) : x.add(k); return x; })} aria-expanded={on}>
                <span className={`sev ${f.severity}`} title={f.severity} />
                <span><span className="ttl">{f.title}</span><br /><span className="fix">{f.fix}</span></span>
                <span className="small muted nowrap">{l.length === 1 ? l[0].kind : `${l.length} ${l.every((x) => x.kind === f.kind) ? `${f.kind}s` : "objects"}`}</span>
                <ChevronDown size={17} style={{ transform: on ? "none" : "rotate(-90deg)", color: "var(--text-3)" }} />
              </button>
              {on && (
                <div className="objs">
                  {l.map((x, i) => (
                    <div key={i} className="obj">
                      <span>
                        {x.kind === "Pod" ? <Link to={podPath(s.id, x.namespace, x.name, x.rule === "crash-loop" || x.rule === "oom-killed" ? "logs" : "details")}>{x.name}</Link>
                          : x.kind === "Node" ? <Link to={`/servers/${s.id}/k8s-nodes/${encodeURIComponent(x.name)}`}>{x.name}</Link>
                          : <button className="lnk" onClick={() => show(refOf(x.kind, x.namespace, x.name))}>{x.name}</button>}
                        {x.namespace && <span className="faint"> in {x.namespace}</span>}
                      </span>
                      <span className="muted" style={{ overflowWrap: "anywhere" }}>{x.detail}</span>
                    </div>
                  ))}
                </div>
              )}
            </div>
          );
        })}
      </div>
    </div>
  );
}
