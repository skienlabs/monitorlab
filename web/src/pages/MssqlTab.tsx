import { BrandIcon } from "../components/OsIcon";
import { useState } from "react";
import { useSearchParams } from "react-router-dom";
import { Database } from "lucide-react";
import { rpc } from "../api";
import { useAuth } from "../auth";
import type { Server } from "../types";
import { CodeBlock, Empty, ErrorBanner, Loading, StateChip, usePoll, Seg } from "../components/ui";
import { SqlWorkbench } from "./SqlWorkbench";
import { LogViewer } from "../components/LogViewer";
import { bytes, pct } from "../format";

interface Instance {
  name: string;
  service: string;
  state: string;
  pid: number | null;
  cpu: number;
  mem: number;
  errorlog: string | null;
  version: string | null;
  edition: string | null;
}
interface Status {
  instances: Instance[];
  query_configured: boolean;
  query?: {
    error?: string;
    info?: Record<string, any>;
    databases?: { name: string; state: string; recovery_model: string; data_mb: number; log_mb: number }[];
    counters?: Record<string, number>;
  };
}

const CONFIG_SNIPPET = `# agent.toml — optional read-only DMV access
[mssql.connection]
host = "127.0.0.1"
port = 1433
user = "monitorlab_monitor"
password = "…"
trust_cert = true

-- on SQL Server:
-- CREATE LOGIN monitorlab_monitor WITH PASSWORD = '…';
-- GRANT VIEW SERVER STATE TO monitorlab_monitor;
-- GRANT VIEW ANY DEFINITION TO monitorlab_monitor;`;

export function MssqlTab({ s }: { s: Server }) {
  const { can } = useAuth();
  const [params, setParams] = useSearchParams();
  const sql = can("mssql.query");
  const view = sql && params.get("v") === "sql" ? "sql" : "status";
  const go = (v: string) => { const p = new URLSearchParams(params); v === "sql" ? p.set("v", v) : p.delete("v"); setParams(p, { replace: true }); };
  const { data, error, reload } = usePoll(() => rpc<Status>(s.id, { op: "mssql_status" }), [s.id], 15_000);
  const [inst, setInst] = useState<string | null>(null);
  if (!s.online) return <Empty icon={<Database size={26} />} title="Server is offline" />;
  if (!data && !error) return <Loading />;
  if (!data) return <ErrorBanner error={error!} onRetry={reload} />;
  const selected = inst ?? data.instances[0]?.name ?? null;
  const q = data.query;

  const nav = sql && (
    <Seg value={view} onChange={go} options={[{ value: "status", label: "Status and error log" }, { value: "sql", label: "Databases and queries" }]} />
  );
  if (view === "sql")
    return (
      <div className="col" style={{ gap: 14 }}>
        <div>{nav}</div>
        {s.hello?.capabilities.sql_client ? <SqlWorkbench s={s} instances={data.instances.map((i) => i.name)} /> : (
          <Empty icon={<BrandIcon brand="sqlserver" size={28} />} title="The agent on this server needs an update">Signing in to databases works with agent 1.4 or newer; this one is {s.hello?.agent_version}.</Empty>
        )}
      </div>
    );

  return (
    <div className="col" style={{ gap: 14 }}>
      {nav && <div>{nav}</div>}
      <div className="grid grid-2">
        {data.instances.map((i) => (
          <div key={i.name} className="card card-pad col" style={{ gap: 12 }}>
            <div className="row">
              <BrandIcon brand="sqlserver" size={22} />
              <h3 className="grow">{i.name === "MSSQLSERVER" ? "Default instance" : i.name}</h3>
              <StateChip state={i.state} />
            </div>
            <div className="small muted">{i.version ?? "Version unknown (error log not readable)"}</div>
            {i.edition && <div className="small faint">{i.edition}</div>}
            <div className="row" style={{ gap: 32 }}>
              <div>
                <div className="small muted">CPU</div>
                <div className="tnum" style={{ fontSize: 22 }}>{pct(i.cpu, 1)}</div>
              </div>
              <div>
                <div className="small muted">Memory</div>
                <div className="tnum" style={{ fontSize: 22 }}>{bytes(i.mem)}</div>
              </div>
              <div>
                <div className="small muted">Service</div>
                <div className="mono small" style={{ marginTop: 6 }}>{i.service}{i.pid ? `, pid ${i.pid}` : ""}</div>
              </div>
            </div>
          </div>
        ))}
      </div>

      {q?.error && <div className="banner warn">Database queries failed: {q.error}</div>}
      {q?.info && (
        <div className="band band-4">
          <div><div className="lb">User sessions</div><div className="big">{q.info.user_sessions ?? "—"}</div></div>
          <div><div className="lb">Active requests</div><div className="big">{q.info.active_requests ?? "—"}</div></div>
          <div><div className="lb">Memory in use</div><div className="big">{bytes((q.info.memory_in_use_kb ?? 0) * 1024)}</div><div className="sub">target {bytes((q.info.target_memory_kb ?? 0) * 1024)}</div></div>
          <div><div className="lb">Page life expectancy</div><div className="big">{q.counters?.["Page life expectancy"] ?? "—"}<small> s</small></div><div className="sub">Low values mean memory pressure</div></div>
        </div>
      )}
      {q?.databases && (
        <div className="card">
          <div className="card-head"><h3>Databases</h3></div>
          <div className="card-body table-wrap">
            <table className="table">
              <thead><tr><th>Name</th><th>State</th><th>Recovery</th><th className="num">Data</th><th className="num">Log</th></tr></thead>
              <tbody>
                {q.databases.map((d) => (
                  <tr key={d.name}>
                    <td className="mono small">{d.name}</td>
                    <td><StateChip state={d.state === "ONLINE" ? "running" : d.state.toLowerCase()} /></td>
                    <td className="small muted">{d.recovery_model}</td>
                    <td className="num">{bytes(d.data_mb * 1048576)}</td>
                    <td className="num">{bytes(d.log_mb * 1048576)}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </div>
      )}
      {!data.query_configured && (
        <details className="card card-pad">
          <summary style={{ cursor: "pointer", fontWeight: 500 }}>Always show sessions, memory counters and database sizes here</summary>
          <p className="small muted">Optionally give the agent a read-only login. Without it, the agent still reports service state, CPU, memory and the error log.</p>
          <CodeBlock>{CONFIG_SNIPPET}</CodeBlock>
        </details>
      )}

      {can("logs.view") && selected && (
        <div className="col" style={{ gap: 10 }}>
          <div className="row">
            <h2 className="grow">Error log</h2>
            {data.instances.length > 1 && (
              <select className="select" style={{ width: 220, height: 36 }} value={selected} onChange={(e) => setInst(e.target.value)}>
                {data.instances.map((i) => <option key={i.name} value={i.name}>{i.name}</option>)}
              </select>
            )}
          </div>
          <LogViewer fileName={`errorlog-${selected}`} height="560px" source={{ serverId: s.id, request: { kind: "mssql_log_follow", instance: selected }, reconnect: false }} />
        </div>
      )}
    </div>
  );
}
