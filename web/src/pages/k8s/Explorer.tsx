import { useEffect, useMemo, useState } from "react";
import { useSearchParams } from "react-router-dom";
import { Search } from "lucide-react";
import { rpc } from "../../api";
import { useAuth } from "../../auth";
import type { Server } from "../../types";
import { BulkBar, CheckCell, HeadCheck, useBulk } from "../../components/Bulk";
import { Empty, ErrorBanner, Loading, SearchBox, Sorted, useConfirm, usePoll } from "../../components/ui";
import { ago, plural } from "../../format";
import { Toolbar } from "../DockerTabs";
import { useObject } from "./object";

interface Res {
  group: string;
  version: string;
  resource: string;
  kind: string;
  namespaced: boolean;
  verbs: string[];
  short: string[];
}
interface Row {
  namespace: string;
  name: string;
  created: number;
  labels: Record<string, string>;
  deleting: boolean;
  cells: any[];
}
interface Table {
  columns: { name: string; type: string; wide: boolean; help: string }[];
  rows: Row[];
  more: number;
}

const FIRST = ["pods", "deployments", "statefulsets", "daemonsets", "services", "ingresses", "configmaps", "secrets"];
const key = (r: Res) => `${r.group}/${r.version}/${r.resource}`;

/** Every resource type of the cluster, custom resources included. */
export function Explorer({ s, ns }: { s: Server; ns: string }) {
  const { can } = useAuth();
  const open = useObject();
  const confirm = useConfirm();
  const [params, setParams] = useSearchParams();
  const types = usePoll(() => rpc<Res[]>(s.id, { op: "k8s_api_resources" }), [s.id], 120_000);
  const [tq, setTq] = useState("");
  const [q, setQ] = useState("");
  const [sel, setSel] = useState("");
  const [selector, setSelector] = useState("");
  const list = types.data ?? [];
  const cur = list.find((r) => key(r) === (params.get("r") ?? "")) ?? list.find((r) => r.resource === "deployments" && r.group === "apps") ?? null;
  const tab = usePoll(
    () => (cur ? rpc<Table>(s.id, { op: "k8s_list", group: cur.group, version: cur.version, resource: cur.resource, namespace: cur.namespaced && ns ? ns : undefined, selector: selector || undefined }) : Promise.resolve(null)),
    [s.id, cur && key(cur), ns, selector],
    15_000,
  );
  useEffect(() => setQ(""), [cur && key(cur)]); // eslint-disable-line react-hooks/exhaustive-deps
  const groups = useMemo(() => {
    const n = tq.trim().toLowerCase();
    const m = new Map<string, Res[]>();
    for (const r of list) {
      if (n && !r.resource.includes(n) && !r.kind.toLowerCase().includes(n) && !r.group.includes(n) && !r.short.includes(n)) continue;
      const g = !r.group || r.group === "apps" || r.group === "batch" ? "Core" : r.group;
      m.set(g, [...(m.get(g) ?? []), r]);
    }
    const rank = (r: Res) => (FIRST.indexOf(r.resource) + 1 || 99);
    m.forEach((v) => v.sort((a, b) => rank(a) - rank(b) || a.kind.localeCompare(b.kind)));
    // Custom resources (their own domains) before Kubernetes' own rarely used groups.
    const w = (g: string) => (g === "Core" ? 0 : g.endsWith(".k8s.io") || !g.includes(".") ? 2 : 1);
    return [...m].sort((a, b) => w(a[0]) - w(b[0]) || a[0].localeCompare(b[0]));
  }, [list, tq]);
  const rows = useMemo(() => {
    const n = q.trim().toLowerCase();
    return (tab.data?.rows ?? []).filter((r) => !n || `${r.namespace}/${r.name}`.toLowerCase().includes(n) || r.cells.some((c) => String(c ?? "").toLowerCase().includes(n)) || Object.entries(r.labels).some(([k, v]) => `${k}=${v}`.includes(n)));
  }, [tab.data, q]);
  const id = (r: Row) => `${r.namespace}/${r.name}`;
  const bulk = useBulk(rows.map(id));
  if (types.error && !types.data) return <ErrorBanner error={types.error} onRetry={types.reload} />;
  if (!types.data) return <Loading />;
  const cols = (tab.data?.columns ?? []).map((c, i) => ({ ...c, i })).filter((c) => !c.wide && !(c.name === "Namespace"));
  const canDel = can("k8s.edit") && !!cur?.verbs.includes("delete");
  const picked = rows.filter((r) => bulk.sel.has(id(r)));
  const removePicked = () =>
    cur &&
    confirm({
      title: `Delete ${plural(picked.length, cur.kind)}?`,
      body: <>{picked.slice(0, 8).map((r) => r.name).join(", ")}{picked.length > 8 ? ` and ${picked.length - 8} more` : ""}. This cannot be undone.</>,
      confirm: "Delete",
      danger: true,
      typeToConfirm: picked.length > 1 || ["namespaces", "customresourcedefinitions", "persistentvolumeclaims", "persistentvolumes"].includes(cur.resource) ? `delete ${picked.length}` : undefined,
      background: () => {
        bulk.clear();
        return { serverId: s.id, label: `Delete ${plural(picked.length, cur.kind)}`, steps: picked.map((r) => ({ op: "k8s_delete", group: cur.group, version: cur.version, resource: cur.resource, namespace: r.namespace || undefined, name: r.name })), parallel: 4 };
      },
    });
  const pick = (r: Res) => {
    const p = new URLSearchParams(params);
    p.set("r", key(r));
    setParams(p, { replace: true });
  };
  return (
    <div className="sqlw" style={{ gridTemplateColumns: undefined }}>
      <div className="tree">
        <div style={{ padding: 8 }}><SearchBox value={tq} onChange={setTq} placeholder={`Find one of ${list.length} types`} /></div>
        <div className="scroll">
          {groups.map(([g, l]) => (
            <div key={g}>
              <div className="rail-h" style={{ fontSize: 12, color: "var(--text-3)", padding: "9px 6px 3px", overflowWrap: "anywhere" }}>{g}</div>
              {l.map((r) => (
                <button key={key(r)} className={`nd ${cur && key(r) === key(cur) ? "on" : ""}`} onClick={() => pick(r)} title={`${r.resource}${r.short.length ? ` (${r.short.join(", ")})` : ""}`}>{r.kind}</button>
              ))}
            </div>
          ))}
          {groups.length === 0 && <div className="small muted" style={{ padding: 8 }}>No such type.</div>}
        </div>
      </div>
      <div style={{ minWidth: 0 }}>
        <Toolbar onRefresh={tab.reload} loading={tab.loading}>
          <SearchBox value={q} onChange={setQ} placeholder={`Filter ${cur?.resource ?? ""}`} />
          <label className="search" style={{ minWidth: 210 }} title="Only objects with these labels, e.g. app=web,tier!=cache">
            <Search size={16} />
            <input value={sel} onChange={(e) => setSel(e.target.value)} onBlur={() => setSelector(sel.trim())} onKeyDown={(e) => e.key === "Enter" && setSelector(sel.trim())} placeholder="Labels, e.g. app=web" aria-label="Label selector" />
          </label>
          {cur && !cur.namespaced && ns && <span className="small muted">{cur.kind} is cluster-wide; the namespace filter does not apply.</span>}
        </Toolbar>
        {tab.error && <ErrorBanner error={tab.error} onRetry={tab.reload} />}
        {canDel && <BulkBar count={picked.length} noun="object" onDelete={removePicked} onClear={bulk.clear} />}
        {!tab.data && !tab.error ? <Loading /> : tab.data && (
          <div className="card table-wrap">
            {rows.length === 0 ? <Empty icon={<Search size={24} />} title={tab.data.rows.length ? "Nothing matches the filter" : `No ${cur?.kind} here`} /> : (
              <Sorted rows={rows} acc={{ name: (r) => r.name, ns: (r) => r.namespace, created: (r) => r.created, ...Object.fromEntries(cols.map((c) => [`c${c.i}`, (r: Row) => { const v = r.cells[c.i]; return v == null || v === "<none>" ? null : /^\d+$/.test(String(v)) ? Number(v) : String(v); }])) }}>{(S) => (
                <table className="table">
                  <thead>
                    <tr>
                      {canDel && <HeadCheck b={bulk} label="Select all" />}
                      {S.th("name", "Name")}
                      {cols.map((c) => <Th key={c.i} help={c.help}>{S.th(`c${c.i}`, c.name)}</Th>)}
                      {S.th("created", "Age")}
                    </tr>
                  </thead>
                  <tbody>
                    {S.rows.map((r) => (
                      <tr key={id(r)} className={bulk.sel.has(id(r)) ? "selected" : ""} style={{ cursor: "pointer" }} onClick={() => cur && open({ ...cur, namespace: r.namespace || null, name: r.name })}>
                        {canDel && <td onClick={(e) => e.stopPropagation()}><CheckCell checked={bulk.sel.has(id(r))} onChange={() => bulk.toggle(id(r))} label={`Select ${r.name}`} /></td>}
                        <td><div style={{ fontWeight: 550, overflowWrap: "anywhere" }}>{r.name}{r.deleting && <span className="chip warn" style={{ marginLeft: 6 }}>deleting</span>}</div>{r.namespace && <div className="small faint">{r.namespace}</div>}</td>
                        {cols.map((c) => <td key={c.i} className="small" style={{ maxWidth: 340, overflowWrap: "anywhere" }}>{r.cells[c.i] == null || r.cells[c.i] === "" ? <span className="faint">—</span> : typeof r.cells[c.i] === "object" ? JSON.stringify(r.cells[c.i]) : String(r.cells[c.i])}</td>)}
                        <td className="small muted nowrap">{ago(r.created)}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              )}</Sorted>
            )}
          </div>
        )}
        {!!tab.data?.more && <div className="small muted" style={{ marginTop: 8 }}>The first 1000 are shown; {tab.data.more} more exist. Narrow it down with a namespace or labels.</div>}
      </div>
    </div>
  );
}

function Th({ children }: { help: string; children: React.ReactElement }) {
  return children;
}
