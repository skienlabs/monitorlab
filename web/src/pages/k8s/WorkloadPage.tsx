import { useMemo, useState } from "react";
import { Link, useNavigate, useParams, useSearchParams } from "react-router-dom";
import { ChevronRight, FileCode2, MoreVertical, Pause, Play, RotateCcw, Scale, Tag as TagIcon, Trash2 } from "lucide-react";
import { api, rpc } from "../../api";
import { useAuth } from "../../auth";
import type { Server } from "../../types";
import { LogViewer } from "../../components/LogViewer";
import { UsageHistory } from "../../components/UsageHistory";
import { CodeEditor } from "../../components/CodeEditor";
import { Dialog, Empty, ErrorBanner, Loading, Menu, REFRESH, Spinner, useConfirm, usePoll, useToast } from "../../components/ui";
import { ago, bytes, dateTime } from "../../format";
import { cores, KIND_LABEL, Pod, podPath, PodStatus, ScaleDialog, UsageCell } from "../K8sTab";
import { ObjectProvider, refOf, useObject } from "./object";
import { Timeline } from "./Timeline";

interface Rev {
  revision: number;
  current: boolean;
  created: number;
  cause: string;
  images: string[];
  replicas: number | null;
  template: string;
}

export function WorkloadPage() {
  const { id = "" } = useParams();
  return <ObjectProvider serverId={id}><Inner /></ObjectProvider>;
}

function Inner() {
  const { id = "", kind = "", ns = "", name = "" } = useParams();
  const [params, setParams] = useSearchParams();
  const { can } = useAuth();
  const confirm = useConfirm();
  const nav = useNavigate();
  const show = useObject();
  const server = usePoll(() => api<Server>(`/servers/${id}`), [id], 30_000);
  const w = usePoll(() => rpc<{ object: any; events: any[] }>(id, { op: "k8s_get", kind, namespace: ns, name }), [id, kind, ns, name], 5_000);
  const pods = usePoll(() => rpc<{ pods: Pod[]; metrics_available: boolean }>(id, { op: "k8s_pods", namespace: ns }), [id, ns], 5_000);
  const [scale, setScale] = useState(false);
  const [image, setImage] = useState(false);
  const label = KIND_LABEL[kind as keyof typeof KIND_LABEL] ?? kind;
  const mine = useMemo(() => {
    const sel: Record<string, string> = w.data?.object?.spec?.selector?.matchLabels ?? {};
    const own = kind === "deployment" ? "ReplicaSet" : label;
    return (pods.data?.pods ?? []).filter((p) => p.workload === name && p.owner?.kind === own && Object.keys(sel).length >= 0);
  }, [pods.data, w.data, name, kind, label]);
  if (w.error && !w.data) return <div className="page"><ErrorBanner error={w.error} onRetry={w.reload} /><Link to={`/servers/${id}?tab=k8s&k=workloads`}>Back to workloads</Link></div>;
  if (!w.data) return <Loading />;
  const o = w.data.object;
  const st = o.status ?? {};
  const want = kind === "daemon_set" ? st.desiredNumberScheduled ?? 0 : o.spec.replicas ?? 1;
  const ready = kind === "daemon_set" ? st.numberReady ?? 0 : st.readyReplicas ?? 0;
  const updated = kind === "daemon_set" ? st.updatedNumberScheduled ?? 0 : st.updatedReplicas ?? 0;
  const paused = !!o.spec.paused;
  const containers: any[] = o.spec.template.spec.containers ?? [];
  const tabs = [["pods", "Pods"], ...(can("logs.view") ? [["logs", "Logs"]] : []), ["revisions", "Revisions"], ["changes", "Changes"], ["usage", "Usage"], ["events", "Events"]] as [string, string][];
  const tab = tabs.some((t) => t[0] === params.get("tab")) ? params.get("tab")! : "pods";
  const act = (title: string, body: string, req: Record<string, unknown>, ok: string, danger = false) => confirm({ title, body, confirm: title.split(" ")[0], danger, action: () => rpc(id, { kind, namespace: ns, name, ...req }).finally(w.reload), success: ok });
  const ref = refOf(label, ns, name)!;
  return (
    <div className="page">
      <div className="page-head" style={{ paddingBottom: 8 }}>
        <div className="grow">
          <div className="crumbs">
            <Link to="/">Overview</Link><ChevronRight size={14} />
            <Link to={`/servers/${id}`}>{server.data?.name ?? "Server"}</Link><ChevronRight size={14} />
            <Link to={`/servers/${id}?tab=k8s&k=workloads`}>Workloads</Link>
          </div>
          <div className="row wrap" style={{ gap: 10 }}>
            <h1 style={{ overflowWrap: "anywhere" }}>{name}</h1>
            <span className={`chip ${want === 0 ? "" : ready < want ? (ready === 0 ? "crit" : "warn") : "good"}`}>{want === 0 ? "scaled to 0" : `${ready} of ${want} ready`}</span>
            {updated < want && <span className="chip info">rolling out, {updated} of {want} updated</span>}
            {paused && <span className="chip warn">rollout paused</span>}
          </div>
          <div className="sub small">{label} in {ns}, created {ago(Date.parse(o.metadata.creationTimestamp))}</div>
        </div>
        <div className="action-bar">
          <button className="btn sm outlined" onClick={() => show(ref)}><FileCode2 size={15} /> YAML</button>
          {can("k8s.control") && <button className="btn sm outlined" onClick={() => act(`Restart ${name}?`, "Pods are replaced one by one (like kubectl rollout restart).", { op: "k8s_rollout_restart" }, `${name} is restarting`)}><RotateCcw size={15} /> Restart</button>}
          {can("k8s.control") && kind !== "daemon_set" && <button className="btn sm outlined" onClick={() => setScale(true)}><Scale size={15} /> Scale</button>}
          {can("k8s.edit") && <button className="btn sm outlined" onClick={() => setImage(true)}><TagIcon size={15} /> Change image</button>}
          {(can("k8s.control") || can("k8s.edit")) && (
            <Menu trigger={<MoreVertical size={17} />}>
              {can("k8s.control") && kind === "deployment" && <button onClick={() => rpc(id, { op: "k8s_rollout_pause", namespace: ns, name, paused: !paused }).finally(w.reload)}>{paused ? <Play size={16} /> : <Pause size={16} />} {paused ? "Resume rollouts" : "Pause rollouts"}</button>}
              {can("k8s.edit") && <button className="danger" onClick={() => confirm({ title: `Delete ${label} ${name}?`, body: "Its pods are stopped and removed. Services, config and volumes stay.", confirm: "Delete", danger: true, typeToConfirm: name, action: () => rpc(id, { op: "k8s_delete", group: ref.group, version: ref.version, resource: ref.resource, namespace: ns, name }).then(() => nav(`/servers/${id}?tab=k8s&k=workloads`)), success: `${name} deleted` })}><Trash2 size={16} /> Delete</button>}
            </Menu>
          )}
        </div>
      </div>
      <div className="tabs" role="tablist">
        {tabs.map(([k, l]) => <button key={k} className={tab === k ? "on" : ""} role="tab" aria-selected={tab === k} onClick={() => setParams({ tab: k }, { replace: true })}>{l}{k === "pods" && <span className="badge">{mine.length}</span>}</button>)}
      </div>
      {tab === "pods" && (
        <div className="col" style={{ gap: 12 }}>
          <div className="card table-wrap">
            {mine.length === 0 ? <Empty icon={<Scale size={24} />} title="No pods">{want === 0 ? "This workload is scaled to 0." : "Look at the events for the reason."}</Empty> : (
              <table className="table">
                <thead><tr><th>Pod</th><th>Status</th><th className="num">Restarts</th><th className="num">CPU</th><th className="num">Memory</th><th>Node</th><th>Age</th></tr></thead>
                <tbody>{mine.map((p) => (
                  <tr key={p.name} style={{ cursor: "pointer" }} onClick={() => nav(podPath(id, ns, p.name))}>
                    <td><Link to={podPath(id, ns, p.name)} onClick={(e) => e.stopPropagation()} style={{ fontWeight: 550, color: "var(--text)" }}>{p.name}</Link></td>
                    <td><PodStatus p={p} /></td>
                    <td className="num tnum">{p.restarts}</td>
                    <td className="num small tnum"><UsageCell used={p.cpu} req={p.cpu_req} lim={p.cpu_lim} fmt={cores} /></td>
                    <td className="num small tnum"><UsageCell used={p.mem} req={p.mem_req} lim={p.mem_lim} fmt={(v) => bytes(v)} /></td>
                    <td className="small">{p.node || "—"}</td>
                    <td className="small muted">{ago(p.created)}</td>
                  </tr>
                ))}</tbody>
              </table>
            )}
          </div>
          <div className="card table-wrap">
            <div className="card-head"><h3>Containers</h3></div>
            <table className="table">
              <thead><tr><th>Name</th><th>Image</th><th>CPU request / limit</th><th>Memory request / limit</th><th>Probes</th></tr></thead>
              <tbody>{containers.map((c) => (
                <tr key={c.name}>
                  <td style={{ fontWeight: 550 }}>{c.name}</td>
                  <td className="mono small" style={{ overflowWrap: "anywhere" }}>{c.image}</td>
                  <td className="small">{c.resources?.requests?.cpu ?? "none"} / {c.resources?.limits?.cpu ?? "none"}</td>
                  <td className="small">{c.resources?.requests?.memory ?? "none"} / {c.resources?.limits?.memory ?? "none"}</td>
                  <td className="small">{["readiness", "liveness", "startup"].filter((p) => c[`${p}Probe`]).join(", ") || "none"}</td>
                </tr>
              ))}</tbody>
            </table>
          </div>
        </div>
      )}
      {tab === "logs" && <LogViewer fileName={name} source={{ serverId: id, request: { kind: "k8s_workload_logs", workload: kind, namespace: ns, name }, reconnect: true, supportsSince: true }} />}
      {tab === "revisions" && <Revisions id={id} kind={kind} ns={ns} name={name} onDone={w.reload} />}
      {tab === "changes" && <Timeline serverId={id} ns={ns} workload={name} />}
      {tab === "usage" && <UsageHistory serverId={id} kind="pod" group={`${ns}/${name}`} />}
      {tab === "events" && (
        <div className="card card-pad col" style={{ gap: 10 }}>
          {w.data.events.length === 0 && <div className="small muted">No events. Kubernetes keeps them for about an hour.</div>}
          {w.data.events.map((e, i) => <div key={i} className="small"><span className={`chip ${e.type === "Warning" ? "warn" : ""}`} style={{ marginRight: 8 }}>{e.reason}</span><span className="faint">{ago(e.last)}{e.count > 1 ? `, ${e.count} times` : ""}</span> {e.message}</div>)}
        </div>
      )}
      {scale && <ScaleDialog serverId={id} w={{ kind: kind as any, namespace: ns, name, desired: want, ready }} onClose={() => setScale(false)} onDone={() => { setScale(false); w.reload(); }} />}
      {image && <ImageDialog id={id} kind={kind} ns={ns} name={name} containers={containers} onClose={() => setImage(false)} onDone={() => { setImage(false); w.reload(); }} />}
    </div>
  );
}

function ImageDialog({ id, kind, ns, name, containers, onClose, onDone }: { id: string; kind: string; ns: string; name: string; containers: any[]; onClose: () => void; onDone: () => void }) {
  const [v, setV] = useState<Record<string, string>>(Object.fromEntries(containers.map((c) => [c.name, c.image])));
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const toast = useToast();
  const changed = containers.filter((c) => v[c.name].trim() && v[c.name].trim() !== c.image);
  const go = async () => {
    setBusy(true);
    try {
      for (const c of changed) await rpc(id, { op: "k8s_set_image", kind, namespace: ns, name, container: c.name, image: v[c.name].trim() });
      toast(`${name} is rolling out the new image`);
      window.dispatchEvent(new Event(REFRESH));
      onDone();
    } catch (e: any) {
      setErr(e.message);
      setBusy(false);
    }
  };
  return (
    <Dialog title={`Change image of ${name}`} onClose={onClose} footer={<><button className="btn" onClick={onClose}>Cancel</button><button className="btn filled" disabled={!changed.length || busy} onClick={go}>{busy && <Spinner />} Roll out</button></>}>
      {containers.map((c, i) => (
        <div key={c.name} className="field"><label htmlFor={`img${i}`}>{containers.length > 1 ? c.name : "Image"}</label><input id={`img${i}`} className="input mono" autoFocus={i === 0} value={v[c.name]} onChange={(e) => setV({ ...v, [c.name]: e.target.value })} /></div>
      ))}
      <div className="small muted">Pods are replaced step by step. The previous version stays available under Revisions.</div>
      {err && <div className="banner crit">{err}</div>}
    </Dialog>
  );
}

function Revisions({ id, kind, ns, name, onDone }: { id: string; kind: string; ns: string; name: string; onDone: () => void }) {
  const { can } = useAuth();
  const confirm = useConfirm();
  const [open, setOpen] = useState<number | null>(null);
  const { data, error, reload } = usePoll(() => rpc<{ revisions: Rev[]; current: number; paused: boolean }>(id, { op: "k8s_rollout_history", kind, namespace: ns, name }), [id, kind, ns, name], 10_000);
  if (error && !data) return <ErrorBanner error={error} onRetry={reload} />;
  if (!data) return <Loading />;
  const cur = data.revisions.find((r) => r.current);
  return (
    <div className="card table-wrap">
      <table className="table">
        <thead><tr><th className="num">Revision</th><th>Images</th><th>Since</th><th>Reason</th><th /></tr></thead>
        <tbody>
          {data.revisions.map((r) => [
            <tr key={r.revision}>
              <td className="num tnum">{r.revision}</td>
              <td className="mono small" style={{ overflowWrap: "anywhere" }}>{r.images.join(", ")}{r.current && <span className="chip good" style={{ marginLeft: 8, fontFamily: "var(--font)" }}>running</span>}</td>
              <td className="small muted" title={dateTime(r.created)}>{ago(r.created)}</td>
              <td className="small">{r.cause || "—"}</td>
              <td className="actions">
                {!r.current && <button className="btn sm" onClick={() => setOpen(open === r.revision ? null : r.revision)}>{open === r.revision ? "Hide" : "Compare"}</button>}
                {!r.current && can("k8s.control") && (
                  <button className="btn sm" disabled={data.paused} title={data.paused ? "Rollouts are paused" : undefined} onClick={() => confirm({ title: `Roll ${name} back to revision ${r.revision}?`, body: `Pods are replaced one by one with ${r.images.join(", ")}.`, confirm: "Roll back", action: () => rpc(id, { op: "k8s_rollback", kind, namespace: ns, name, revision: r.revision }).finally(() => { reload(); onDone(); }), success: `${name} is rolling back` })}><RotateCcw size={14} /> Roll back</button>
                )}
              </td>
            </tr>,
            open === r.revision && <tr key={`${r.revision}d`}><td colSpan={5}><div className="small muted" style={{ marginBottom: 6 }}>What going back from {cur?.revision} to {r.revision} would change:</div><CodeEditor lang="yaml" readOnly value={r.template} original={cur?.template ?? ""} height="320px" label="Difference" /></td></tr>,
          ])}
        </tbody>
      </table>
    </div>
  );
}
