import { api } from "./api";

export interface TaskSpec {
  serverId: string;
  label: string;
  steps: Record<string, unknown>[];
  /** Steps at the same time, 1 to 4. */
  parallel?: number;
}

export interface Task {
  id: number;
  server_id: string;
  server: string;
  label: string;
  op: string;
  state: "running" | "done" | "failed" | "stopped";
  total: number;
  finished: number;
  errors: string[];
  results: any[];
  started_at: number;
  ended_at: number | null;
}

/** Fired on the window when a task was started, so the tray looks right away. */
export const TASK_STARTED = "monitorlab:task";

export async function startTask(t: TaskSpec): Promise<Task> {
  const r = await api<Task>(`/servers/${encodeURIComponent(t.serverId)}/tasks`, { method: "POST", body: { label: t.label, steps: t.steps, parallel: t.parallel } });
  window.dispatchEvent(new CustomEvent(TASK_STARTED, { detail: r }));
  return r;
}
