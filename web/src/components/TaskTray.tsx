import { useCallback, useEffect, useRef, useState } from "react";
import { Ban, CircleCheck, CircleX, ListChecks, X } from "lucide-react";
import { api } from "../api";
import { Task, TASK_STARTED } from "../tasks";
import { ago, bytes } from "../format";
import { Meter, REFRESH, Spinner, useToast } from "./ui";

/** One line about what a finished task did. */
function outcome(t: Task): string {
  if (t.state === "stopped") return `Stopped after ${t.finished} of ${t.total}`;
  const r = t.results;
  const freed = r.reduce((a, x) => a + (x?.space_reclaimed ?? 0), 0);
  const deleted = r.reduce((a, x) => a + (x?.deleted ?? 0), 0);
  if (t.op === "docker_prune") return `Removed ${deleted} item${deleted === 1 ? "" : "s"}, freed ${bytes(freed)}`;
  if (t.op === "k8s_drain" && r[0]) return `${r[0].evicted} pod${r[0].evicted === 1 ? "" : "s"} moved away`;
  if (t.total > 1) return `${t.finished - t.errors.length} of ${t.total} done`;
  return "Done";
}

const secs = (ms: number) => (ms < 60_000 ? `${Math.max(0, Math.round(ms / 1000))} s` : `${Math.floor(ms / 60_000)} min ${Math.round((ms % 60_000) / 1000)} s`);

/** First letter only: "Freed 1.2 GiB" keeps its unit. */
const lower = (s: string) => s.charAt(0).toLowerCase() + s.slice(1);

export function TaskTray() {
  const [tasks, setTasks] = useState<Task[]>([]);
  const [open, setOpen] = useState(false);
  const [, tick] = useState(0);
  const toast = useToast();
  const seen = useRef<Map<number, string> | null>(null);
  const box = useRef<HTMLDivElement>(null);

  const load = useCallback(async () => {
    let l: Task[];
    try {
      l = await api<Task[]>("/tasks");
    } catch {
      return;
    }
    const prev = seen.current;
    if (prev) {
      let finished = false;
      for (const t of l) {
        if (t.state !== "running" && prev.get(t.id) === "running") {
          finished = true;
          if (t.state === "failed") toast(`${t.label}: ${t.errors.length > 1 ? `${t.errors.length} steps failed` : t.errors[0]}`, true);
          else toast(`${t.label}: ${lower(outcome(t))}`);
        }
      }
      if (finished) window.dispatchEvent(new Event(REFRESH));
    }
    seen.current = new Map(l.map((t) => [t.id, t.state]));
    setTasks(l);
  }, [toast]);

  const running = tasks.filter((t) => t.state === "running").length;
  useEffect(() => {
    load();
    const started = (e: Event) => {
      const t = (e as CustomEvent<Task>).detail;
      seen.current?.set(t.id, "running");
      setTasks((l) => [t, ...l.filter((x) => x.id !== t.id)]);
      toast(`${t.label}: running in the background`);
      window.setTimeout(load, 700);
    };
    window.addEventListener(TASK_STARTED, started);
    return () => window.removeEventListener(TASK_STARTED, started);
  }, [load, toast]);
  useEffect(() => {
    const t = window.setInterval(() => {
      if (running || document.visibilityState === "visible") load();
      if (running) tick((x) => x + 1);
    }, running ? 2000 : 30_000);
    return () => window.clearInterval(t);
  }, [running, load]);
  useEffect(() => {
    if (!open) return;
    const out = (e: MouseEvent) => !box.current?.contains(e.target as Node) && setOpen(false);
    const key = (e: KeyboardEvent) => e.key === "Escape" && setOpen(false);
    document.addEventListener("mousedown", out);
    document.addEventListener("keydown", key);
    return () => {
      document.removeEventListener("mousedown", out);
      document.removeEventListener("keydown", key);
    };
  }, [open]);

  const bad = tasks.filter((t) => t.state === "failed").length;
  const remove = (t: Task) => api(`/tasks/${t.id}`, { method: "DELETE" }).then(load).catch(() => {});
  return (
    <div ref={box}>
      <button className="icon-btn tasks-btn" onClick={() => setOpen((o) => !o)} aria-expanded={open} aria-label={running ? `Tasks, ${running} running` : "Tasks"} title="Background tasks">
        {running ? <Spinner /> : <ListChecks size={19} />}
        {running > 0 ? <span className="n">{running}</span> : bad > 0 ? <span className="n bad">{bad}</span> : null}
      </button>
      {open && (
        <div className="tasks-pop" role="dialog" aria-label="Background tasks">
          <div className="hd">
            <h3 className="grow">Background tasks</h3>
            {tasks.some((t) => t.state !== "running") && <button className="btn sm" onClick={() => api("/tasks", { method: "DELETE" }).then(load)}>Clear finished</button>}
          </div>
          {tasks.length === 0 && <div className="small muted" style={{ padding: 16 }}>Nothing is running. Cleanups, image pulls, drains and bulk deletes show up here, and keep going if you leave the page or close the browser.</div>}
          {tasks.map((t) => (
            <div key={t.id} className="task">
              {t.state === "running" ? <span className="spinner" style={{ width: 16, height: 16 }} /> : t.state === "done" ? <CircleCheck size={17} color="var(--good)" /> : t.state === "failed" ? <CircleX size={17} color="var(--crit)" /> : <Ban size={17} color="var(--text-3)" />}
              <span className="t">{t.label}</span>
              {t.state === "running" ? (
                t.total > 1 ? <button className="icon-btn sm" title="Stop after the current step" aria-label="Stop" onClick={() => remove(t)}><Ban size={15} /></button> : <span />
              ) : (
                <button className="icon-btn sm" title="Remove from the list" aria-label="Remove" onClick={() => remove(t)}><X size={15} /></button>
              )}
              {t.state === "running" && t.total > 1 && <Meter value={(t.finished / t.total) * 100} warn={101} crit={101} />}
              <span className="m">
                {t.server}, {t.state === "running" ? `${t.total > 1 ? `${t.finished} of ${t.total}, ` : ""}running for ${secs(Date.now() - t.started_at)}` : `${t.errors.length && t.total === 1 ? "failed" : lower(outcome(t))}, ${ago(t.ended_at ?? 0)}`}
              </span>
              {t.errors.slice(0, 5).map((e, i) => <span key={i} className="m err">{e}</span>)}
              {t.errors.length > 5 && <span className="m err">and {t.errors.length - 5} more</span>}
            </div>
          ))}
        </div>
      )}
    </div>
  );
}
