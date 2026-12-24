import { createContext, ReactNode, useCallback, useContext, useEffect, useState } from "react";
import { Eye, Pencil, Trash2, X } from "lucide-react";
import { rpc } from "../../api";
import { useAuth } from "../../auth";
import { CodeEditor } from "../../components/CodeEditor";
import { CopyButton, ErrorBanner, Loading, REFRESH, Spinner, useConfirm, usePoll, useToast } from "../../components/ui";
import { ago } from "../../format";

export interface ObjRef {
  group: string;
  version: string;
  resource: string;
  kind: string;
  namespace?: string | null;
  name: string;
}

/** Built-in kinds other screens link to. */
const KINDS: Record<string, [string, string, string]> = {
  Pod: ["", "v1", "pods"],
  Service: ["", "v1", "services"],
  Node: ["", "v1", "nodes"],
  Namespace: ["", "v1", "namespaces"],
  ConfigMap: ["", "v1", "configmaps"],
  Secret: ["", "v1", "secrets"],
  PersistentVolumeClaim: ["", "v1", "persistentvolumeclaims"],
  PersistentVolume: ["", "v1", "persistentvolumes"],
  Deployment: ["apps", "v1", "deployments"],
  StatefulSet: ["apps", "v1", "statefulsets"],
  DaemonSet: ["apps", "v1", "daemonsets"],
  Job: ["batch", "v1", "jobs"],
  CronJob: ["batch", "v1", "cronjobs"],
  Ingress: ["networking.k8s.io", "v1", "ingresses"],
  HorizontalPodAutoscaler: ["autoscaling", "v2", "horizontalpodautoscalers"],
  PodDisruptionBudget: ["policy", "v1", "poddisruptionbudgets"],
};
export function refOf(kind: string, namespace: string | null | undefined, name: string): ObjRef | null {
  const k = KINDS[kind];
  return k ? { group: k[0], version: k[1], resource: k[2], kind, namespace, name } : null;
}

const Ctx = createContext<(r: ObjRef | null) => void>(() => {});
/** Open any Kubernetes object in the side panel. */
export const useObject = () => useContext(Ctx);

export function ObjectProvider({ serverId, children }: { serverId: string; children: ReactNode }) {
  const [ref, setRef] = useState<ObjRef | null>(null);
  return (
    <Ctx.Provider value={setRef}>
      {children}
      {ref && <ObjectDrawer key={`${ref.group}/${ref.resource}/${ref.namespace}/${ref.name}`} serverId={serverId} r={ref} onClose={() => setRef(null)} />}
    </Ctx.Provider>
  );
}

interface ObjData {
  yaml: string;
  object: any;
  events: { type: string; reason: string; message: string; count: number; last: number }[];
  hidden: boolean;
  has_values: boolean;
}

export interface ApplyResult {
  kind: string;
  namespace: string | null;
  name: string;
  action: "created" | "updated" | "unchanged" | "failed";
  before?: string;
  after?: string;
  error?: string;
  conflict?: boolean;
  note?: string;
}

export function Drawer({ onClose, children, guard }: { onClose: () => void; children: ReactNode; /** Return false to keep the panel open. */ guard?: () => boolean }) {
  const close = useCallback(() => (!guard || guard()) && onClose(), [guard, onClose]);
  useEffect(() => {
    const k = (e: KeyboardEvent) => {
      // A dialog on top, or the editor's own search box, takes Escape first.
      if (e.key === "Escape" && !document.querySelector(".scrim") && !(e.target as HTMLElement)?.closest?.(".cm-editor")) close();
    };
    window.addEventListener("keydown", k);
    return () => window.removeEventListener("keydown", k);
  }, [close]);
  return (
    <>
      <div className="drawer-scrim" onMouseDown={close} />
      <aside className="drawer" role="dialog" aria-modal="true">{children}</aside>
    </>
  );
}

function ObjectDrawer({ serverId, r, onClose }: { serverId: string; r: ObjRef; onClose: () => void }) {
  const { can } = useAuth();
  const confirm = useConfirm();
  const toast = useToast();
  const [tab, setTab] = useState<"yaml" | "events">("yaml");
  const [reveal, setReveal] = useState(false);
  const [edit, setEdit] = useState<string | null>(null);
  const [preview, setPreview] = useState<ApplyResult | null>(null);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const q = { group: r.group, version: r.version, resource: r.resource, namespace: r.namespace || undefined, name: r.name };
  const { data, error, reload } = usePoll(() => rpc<ObjData>(serverId, { op: "k8s_object", ...q, reveal }), [serverId, r.resource, r.namespace, r.name, reveal]);
  const dirty = edit != null && data != null && edit !== data.yaml;
  const guard = () => !dirty || window.confirm("Close without saving your changes?");

  const send = async (dry: boolean) => {
    setBusy(true);
    setErr(null);
    try {
      const x = await rpc<{ results: ApplyResult[] }>(serverId, { op: "k8s_apply", yaml: edit, namespace: r.namespace || undefined, replace: true, dry_run: dry });
      const o = x.results[0];
      if (o.action === "failed") setErr(o.conflict ? "Someone or something changed this object after you opened it. Reload it and make your change again." : o.error ?? "Failed");
      else if (dry) setPreview(o);
      else {
        toast(`${r.name} saved`);
        setEdit(null);
        setPreview(null);
        reload();
        window.dispatchEvent(new Event(REFRESH));
      }
    } catch (e: any) {
      setErr(e.message);
    } finally {
      setBusy(false);
    }
  };
  const del = () =>
    confirm({
      title: `Delete ${r.kind} ${r.name}?`,
      body: r.kind === "Namespace" ? "Everything in this namespace is deleted with it: workloads, services, secrets and volume claims." : r.kind === "CustomResourceDefinition" ? "Every object of this type in the whole cluster is deleted with it." : r.kind === "PersistentVolumeClaim" ? "Depending on its storage class, the data on the volume is deleted too." : "This cannot be undone. Things created by it are removed as well.",
      confirm: "Delete",
      danger: true,
      typeToConfirm: ["Namespace", "CustomResourceDefinition", "PersistentVolumeClaim", "PersistentVolume"].includes(r.kind) ? r.name : undefined,
      action: () => rpc(serverId, { op: "k8s_delete", ...q }).then(() => { onClose(); window.dispatchEvent(new Event(REFRESH)); }),
      success: `${r.name} deleted`,
    });

  return (
    <Drawer onClose={onClose} guard={guard}>
      <div className="drawer-head">
        <div className="grow">
          <h2>{r.name}</h2>
          <div className="small muted">{r.kind}{r.namespace ? ` in ${r.namespace}` : ""}{data?.object?.metadata?.creationTimestamp ? `, created ${ago(Date.parse(data.object.metadata.creationTimestamp))}` : ""}</div>
        </div>
        {data && edit == null && (
          <>
            {data.has_values && !reveal && can("k8s.secrets") && <button className="btn sm outlined" onClick={() => setReveal(true)}><Eye size={15} /> Show values</button>}
            {can("k8s.edit") && <button className="btn sm outlined" disabled={data.hidden} title={data.hidden ? (can("k8s.secrets") ? "Show the values first" : "Editing needs the permission to view secrets") : undefined} onClick={() => { setEdit(data.yaml); setTab("yaml"); }}><Pencil size={15} /> Edit</button>}
            {can("k8s.edit") && <button className="icon-btn sm danger" title="Delete" aria-label="Delete" onClick={del}><Trash2 size={16} /></button>}
          </>
        )}
        <button className="icon-btn sm" aria-label="Close" onClick={() => guard() && onClose()}><X size={18} /></button>
      </div>
      <div className="tabs">
        <button className={tab === "yaml" ? "on" : ""} onClick={() => setTab("yaml")}>YAML</button>
        <button className={tab === "events" ? "on" : ""} onClick={() => setTab("events")}>Events{data?.events.length ? <span className="badge">{data.events.length}</span> : null}</button>
      </div>
      <div className="drawer-body" style={{ paddingTop: 12 }}>
        {error && !data && <ErrorBanner error={error} onRetry={reload} />}
        {!data && !error && <Loading />}
        {err && <div className="banner crit" style={{ whiteSpace: "pre-wrap" }}><span className="grow">{err}</span>{err.startsWith("Someone") && <button className="btn sm" onClick={() => { setErr(null); setEdit(null); setPreview(null); reload(); }}>Reload</button>}</div>}
        {data && tab === "yaml" && (
          <>
            {data.hidden && <div className="small muted">Values are hidden. {can("k8s.secrets") ? "Showing them is recorded in the audit log." : "Ask an administrator for the permission to view them."}</div>}
            {preview ? (
              preview.action === "unchanged" ? <div className="banner">The cluster sees no difference, so there is nothing to save.</div> : (
                <>
                  <div className="small muted">What the cluster will change. Checked by the API server, not saved yet.</div>
                  <CodeEditor key="diff" lang="yaml" value={preview.after ?? ""} original={preview.before ?? ""} readOnly height="calc(100vh - 250px)" label="Changes" />
                </>
              )
            ) : (
              <div style={{ position: "relative" }}>
                <CodeEditor key={edit == null ? "view" : "edit"} lang="yaml" value={edit ?? data.yaml} onChange={edit == null ? undefined : setEdit} readOnly={edit == null} height={`calc(100vh - ${edit == null ? 190 : 240}px)`} />
                {edit == null && <span style={{ position: "absolute", right: 14, top: 6, zIndex: 3 }}><CopyButton text={data.yaml} label="Copy YAML" /></span>}
              </div>
            )}
          </>
        )}
        {data && tab === "events" && (
          <div className="col" style={{ gap: 10 }}>
            {data.events.length === 0 && <div className="small muted">No events. Kubernetes keeps them for about an hour.</div>}
            {data.events.map((e, i) => (
              <div key={i} className="small">
                <span className={`chip ${e.type === "Warning" ? "warn" : ""}`} style={{ marginRight: 8 }}>{e.reason}</span>
                <span className="faint">{ago(e.last)}{e.count > 1 ? `, ${e.count} times` : ""}</span>
                <div style={{ marginTop: 3, overflowWrap: "anywhere" }}>{e.message}</div>
              </div>
            ))}
          </div>
        )}
      </div>
      {edit != null && (
        <div className="drawer-foot">
          <span className="small muted grow">{preview ? "" : "Ctrl+F searches in the text"}</span>
          {preview ? (
            <>
              <button className="btn" disabled={busy} onClick={() => setPreview(null)}>Back to editing</button>
              <button className="btn filled" disabled={busy || preview.action === "unchanged"} onClick={() => send(false)}>{busy && <Spinner />} Save</button>
            </>
          ) : (
            <>
              <button className="btn" disabled={busy} onClick={() => { if (guard()) { setEdit(null); setErr(null); } }}>Cancel</button>
              <button className="btn filled" disabled={busy || !dirty} onClick={() => send(true)}>{busy && <Spinner />} Review changes</button>
            </>
          )}
        </div>
      )}
    </Drawer>
  );
}
