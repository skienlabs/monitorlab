import { useMemo, useState } from "react";
import { useNavigate } from "react-router-dom";
import { Waypoints } from "lucide-react";
import { rpc } from "../../api";
import type { Server } from "../../types";
import { Empty, ErrorBanner, Loading, usePoll } from "../../components/ui";
import { Toolbar } from "../DockerTabs";
import { podPath, workloadPath } from "../K8sTab";
import { refOf, useObject } from "./object";

interface N {
  id: string;
  col: number;
  kind: string;
  key?: string;
  name: string;
  status: string;
  note: string;
  missing?: boolean;
}

const COLS = ["Ingress", "Service", "Workload", "Pod", "Volume"];
const H = 42;
const GAP = 8;
const TOP = 28;

/** Order each column by the average position of its neighbours to the left, so lines cross less. */
function layout(nodes: N[], edges: [string, string][]) {
  const used = COLS.map((_, c) => c).filter((c) => nodes.some((n) => n.col === c));
  const pos = new Map<string, { x: number; y: number }>();
  const bad = (n: N) => (n.status === "crit" ? 0 : n.status === "warn" ? 1 : 2);
  let height = 0;
  used.forEach((c, ci) => {
    const l = nodes.filter((n) => n.col === c);
    const w = (n: N) => {
      const ys = edges.filter((e) => e[1] === n.id && pos.has(e[0])).map((e) => pos.get(e[0])!.y);
      return ys.length ? ys.reduce((a, b) => a + b, 0) / ys.length : null;
    };
    const known = l.map((n) => ({ n, w: w(n) }));
    known.sort((a, b) => (a.w == null ? 1 : 0) - (b.w == null ? 1 : 0) || (a.w ?? 0) - (b.w ?? 0) || bad(a.n) - bad(b.n) || a.n.name.localeCompare(b.n.name, undefined, { numeric: true }));
    let y = TOP;
    for (const { n, w } of known) {
      y = Math.max(y, w ?? y);
      pos.set(n.id, { x: ci, y });
      y += H + GAP;
    }
    height = Math.max(height, y);
  });
  return { pos, height, used };
}

export function Topology({ s, ns, onNs, namespaces }: { s: Server; ns: string; onNs: (n: string) => void; namespaces: string[] }) {
  const pick = ns || namespaces.find((n) => !n.startsWith("kube-") && n !== "default") || "default";
  const { data, error, loading, reload } = usePoll(() => rpc<{ nodes: N[]; edges: [string, string][] }>(s.id, { op: "k8s_topology", namespace: pick }), [s.id, pick], 15_000);
  const [sel, setSel] = useState<string | null>(null);
  const nav = useNavigate();
  const show = useObject();
  const L = useMemo(() => (data ? layout(data.nodes, data.edges) : null), [data]);
  const hot = useMemo(() => {
    if (!sel || !data) return null;
    const set = new Set([sel]);
    // Everything up- and downstream of the node.
    for (const dir of [0, 1]) {
      const q = [sel];
      while (q.length) {
        const c = q.pop()!;
        for (const e of data.edges) if (e[dir] === c && !set.has(e[1 - dir])) { set.add(e[1 - dir]); q.push(e[1 - dir]); }
      }
    }
    return set;
  }, [sel, data]);
  if (error && !data) return <ErrorBanner error={error} onRetry={reload} />;
  if (!data || !L) return <Loading />;
  const n = L.used.length;
  const W = 100 / n;
  const x = (c: number) => c * W;
  const boxW = `calc(${W}% - 46px)`;
  const go = (d: N) => {
    if (d.missing) return;
    if (d.kind === "Pod") nav(podPath(s.id, pick, d.name));
    else if (d.key) nav(workloadPath(s.id, d.key, pick, d.name));
    else show(refOf(d.kind, pick, d.name));
  };
  return (
    <div>
      <Toolbar onRefresh={reload} loading={loading}>
        {!ns && <span className="small muted">The map shows one namespace at a time:</span>}
        {!ns && <select className="select" style={{ width: 220 }} value={pick} onChange={(e) => onNs(e.target.value)} aria-label="Namespace">{namespaces.map((x) => <option key={x}>{x}</option>)}</select>}
        {ns && <span className="small muted">Point at something to see what it is connected to. Click opens it.</span>}
      </Toolbar>
      {data.nodes.length === 0 ? <Empty icon={<Waypoints size={26} />} title={`Nothing runs in ${pick}`} /> : (
        <div className={`topo card ${hot ? "sel" : ""}`} style={{ padding: 14 }}>
          <div className="topo-in" style={{ height: L.height }}>
            <svg width="100%" height={L.height} viewBox={`0 0 1000 ${L.height}`} preserveAspectRatio="none">
              {data.edges.map(([a, b], i) => {
                const p = L.pos.get(a), q = L.pos.get(b);
                if (!p || !q) return null;
                // Starts behind the box, whose right edge is a fixed number of pixels.
                const x0 = (x(p.x) + W) * 10 - 100, x1 = x(q.x) * 10;
                const y0 = p.y + H / 2, y1 = q.y + H / 2, m = x1 - 22;
                return <path key={i} className={hot?.has(a) && hot.has(b) ? "hot" : ""} vectorEffect="non-scaling-stroke" d={`M${x0} ${y0}H${x1 - 50}C${m} ${y0} ${m} ${y1} ${x1} ${y1}`} />;
              })}
            </svg>
            {L.used.map((c, i) => <span key={c} className="topo-col-h" style={{ left: `${x(i)}%` }}>{COLS[c]}</span>)}
            {data.nodes.map((d) => {
              const p = L.pos.get(d.id)!;
              return (
                <button key={d.id} className={`topo-n ${d.status} ${d.missing ? "missing" : ""} ${hot?.has(d.id) ? "hot" : ""}`} style={{ left: `${x(p.x)}%`, top: p.y, width: boxW, height: H }} title={`${d.kind} ${d.name}\n${d.note}`}
                  onMouseEnter={() => setSel(d.id)} onMouseLeave={() => setSel(null)} onFocus={() => setSel(d.id)} onBlur={() => setSel(null)} onClick={() => go(d)}>
                  <b>{d.name}</b>
                  <span>{d.note}{d.col === 2 && d.kind !== "Deployment" ? `, ${d.kind}` : ""}</span>
                </button>
              );
            })}
          </div>
        </div>
      )}
    </div>
  );
}
