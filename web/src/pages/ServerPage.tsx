import { ReactNode, useEffect, useMemo, useState } from "react";
import { Link, useParams, useSearchParams } from "react-router-dom";
import { ArrowDown, ArrowUp, ChevronDown, CalendarClock, BellRing, Wrench, ChevronRight, Cog, Layers3, ScrollText, HardDrive, Layers, Network, RefreshCw, Sparkles, Activity, Cpu, SquareTerminal } from "lucide-react";
import { api, openStream, rpc } from "../api";
import { useAuth } from "../auth";
import type { Metrics, Server } from "../types";
import { CopyButton, ErrorBanner, Loading, Meter, Seg, Spinner, StatusChip, useLocalStorage, usePoll, Sorted } from "../components/ui";
import { ChartMark, TimeChart } from "../components/Chart";
import { OsIcon, BrandIcon } from "../components/OsIcon";
import { Gauge, Spark } from "../components/Gauge";
import { bytes, dateTime, duration, pct, rate, ratio } from "../format";
import { ContainersTab, ImagesTab, NetworksTab, CleanupTab, VolumesTab } from "./DockerTabs";
import { MssqlTab } from "./MssqlTab";
import { PostgresTab } from "./PostgresTab";
import { ScheduleTab } from "./Schedule";
import { HostTerminal } from "../components/Terminal";
import { IisTab } from "./IisTab";
import { KubernetesTab } from "./K8sTab";
import { StacksTab } from "./Stacks";
import { MaintenanceCard, RulesCard } from "./AlertSettings";
import { ServicesTab, SystemLogsTab } from "./Services";
import { Alert, AlertsTable } from "./AlertsPage";

type Range = "15m" | "1h" | "6h" | "24h" | "7d" | "30d";
const RANGES: Range[] = ["15m", "1h", "6h", "24h", "7d", "30d"];

interface MetricsResp {
  ts: number[];
  series: Record<string, (number | null)[]>;
}

/** A chart card that can be folded away; the choice is remembered per title. */
export function ChartCard({ title, now, peak, accent, children, defaultOpen = true }: { title: string; now?: ReactNode; peak?: ReactNode; accent?: string; children: ReactNode; defaultOpen?: boolean }) {
  const key = `ml.chart.${title}`;
  const [open, setOpen] = useState<boolean>(() => {
    try {
      const v = localStorage.getItem(key);
      return v == null ? defaultOpen : v === "1";
    } catch {
      return defaultOpen;
    }
  });
  const toggle = () =>
    setOpen((o) => {
      try { localStorage.setItem(key, o ? "0" : "1"); } catch {}
      return !o;
    });
  return (
    <div className={`card chart-card ${open ? "" : "folded"}`} data-accent={accent}>
      <button type="button" className="chart-head chart-toggle" onClick={toggle} aria-expanded={open}>
        <ChevronDown size={18} className="chev" />
        <h3>{title}</h3>
        {peak != null && <div className="peak" title="Highest value in the selected range">{peak}</div>}
        {now != null && <div className="now">{now}</div>}
      </button>
      {open && children}
    </div>
  );
}

const pctFmt = (v: number) => `${Math.round(v)}%`;
const bytesFmt = (v: number) => bytes(v, 0);
const rateFmt = (v: number) => rate(v);

const RANGE_SECS: Record<Range, number> = { "15m": 900, "1h": 3600, "6h": 21600, "24h": 86400, "7d": 604800, "30d": 2592000 };
const LIVE_MS = 2000;

/** Live system samples (every 2 s) streamed straight from the agent while the page is open. */
function useLiveSamples(serverId: string, online: boolean) {
  const [samples, setSamples] = useState<Metrics[]>([]);
  const [retry, setRetry] = useState(0);
  useEffect(() => {
    if (!online) return;
    let timer: number | undefined;
    const c = openStream(serverId, { kind: "system_live", interval_ms: LIVE_MS }, {
      onData: (d) => {
        if (d?.k !== "live") return;
        const cutoff = Date.now() - 3_600_000;
        setSamples((prev) => [...prev.filter((p) => p.ts >= cutoff), d as Metrics]);
      },
      // Reconnect after an agent restart / network blip.
      onEnd: () => (timer = window.setTimeout(() => setRetry((r) => r + 1), 5000)),
    });
    return () => {
      window.clearTimeout(timer);
      c.close();
    };
  }, [serverId, online, retry]);
  useEffect(() => setSamples([]), [serverId]);
  return samples;
}

const LIVE_KEYS: Record<string, (m: Metrics) => number | null> = {
  cpu: (m) => m.cpu,
  mem_pct: (m) => (m.mem_total > 0 ? (m.mem_used / m.mem_total) * 100 : null),
  mem_used: (m) => m.mem_used,
  net_rx: (m) => m.net_rx_bps,
  net_tx: (m) => m.net_tx_bps,
  disk_read: (m) => m.disk_read_bps,
  disk_write: (m) => m.disk_write_bps,
};

function OverviewTab({ s }: { s: Server }) {
  const [range, setRange] = useLocalStorage<Range>("monitorlab.range", "1h");
  const long = range === "7d" || range === "30d";
  const { data } = usePoll(() => api<MetricsResp>(`/servers/${s.id}/metrics?range=${range}`), [s.id, range], long ? 60_000 : 15_000);
  const live = useLiveSamples(s.id, s.online);
  const last = live[live.length - 1];
  // Live values for the headline numbers; Docker/SQL/IIS summaries still come from the periodic sample.
  const m: Metrics | null = s.latest && last && last.ts > s.latest.ts ? { ...last, process_count: s.latest.process_count, docker: s.latest.docker, mssql: s.latest.mssql, iis: s.latest.iis } : s.latest;
  const h = s.hello;
  // Short ranges: stored history followed by the live 2-second samples, as a sliding window.
  const { ts, ser } = useMemo(() => {
    const hts = data?.ts ?? [];
    const hser = data?.series ?? {};
    if (!(range === "15m" || range === "1h") || live.length === 0) return { ts: hts, ser: hser };
    const lastHist = hts.length ? hts[hts.length - 1] : 0;
    const add = live.filter((x) => x.ts / 1000 > lastHist);
    const from = Date.now() / 1000 - RANGE_SECS[range];
    const start = hts.findIndex((t) => t >= from);
    const cut = start < 0 ? hts.length : start;
    const outTs = [...hts.slice(cut), ...add.map((x) => x.ts / 1000)];
    const out: Record<string, (number | null)[]> = {};
    for (const k of new Set([...Object.keys(hser), ...Object.keys(LIVE_KEYS)])) {
      const f = LIVE_KEYS[k] ?? LIVE_KEYS[k.replace(/_max$/, "")];
      out[k] = [...(hser[k] ?? new Array(hts.length).fill(null)).slice(cut), ...add.map((x) => (f ? f(x) : null))];
    }
    return { ts: outTs, ser: out };
  }, [data, live, range]);
  const col = (k: string) => ser[k] ?? [];
  /** About 40 points of the visible range, for the small curves. */
  const short = (k: string) => {
    const a = col(k);
    const n = Math.max(1, Math.ceil(a.length / 40));
    const out: (number | null)[] = [];
    for (let i = 0; i < a.length; i += n) {
      const part = a.slice(i, i + n).filter((x): x is number => x != null);
      out.push(part.length ? part.reduce((x, y) => x + y, 0) / part.length : null);
    }
    return out;
  };
  // What happened, on the charts: alerts, and changes in the cluster.
  const { can } = useAuth();
  const k8s = !!h?.capabilities.kubernetes && can("k8s.view");
  const { data: marks } = usePoll<ChartMark[]>(
    async () => {
      const [al, ch] = await Promise.all([
        api<Alert[]>(`/alerts?state=all&server=${encodeURIComponent(s.id)}&limit=100`).catch(() => [] as Alert[]),
        k8s ? api<any[]>(`/servers/${s.id}/k8s/timeline?days=${range === "30d" ? 30 : range === "7d" ? 7 : 1}`).catch(() => []) : Promise.resolve([]),
      ]);
      return [
        ...al.map((a) => ({ ts: a.started_at / 1000, text: a.message, kind: "alert" as const })),
        ...ch.filter((c) => c.kind === "change" || (c.kind === "problem" && c.object === "Node")).slice(0, 60).map((c) => ({ ts: c.ts / 1000, text: `${c.name}: ${c.title}${c.detail ? `, ${c.detail}` : ""}`, kind: (c.kind === "problem" ? "problem" : "change") as "problem" | "change" })),
      ];
    },
    [s.id, range, k8s],
    60_000,
  );
  const sync = `srv-${s.id}`;
  const empty = s.online && (range === "7d" || range === "30d") ? "Nothing yet. This period fills in every 5 minutes; use 1h or 6h until then." : undefined;
  /** Highest sample in the selected range, with the moment it happened. */
  const peakOf = (key: string | string[], fmt: (v: number) => string, labels?: string[]): ReactNode => {
    const keys = Array.isArray(key) ? key : [key];
    const day = range === "15m" || range === "1h" || range === "6h" || range === "24h";
    const parts = keys.map((k, n) => {
      const mx = col(`${k}_max`);
      const a = mx.length ? mx : col(k);
      let bi = -1;
      for (let i = 0; i < a.length; i++) if (a[i] != null && (bi < 0 || (a[i] as number) > (a[bi] as number))) bi = i;
      if (bi < 0) return null;
      const d = new Date(ts[bi] * 1000);
      const when = day ? d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" }) : d.toLocaleString([], { day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" });
      return <span key={k} title={when}>{labels?.[n] ?? ""}<b>{fmt(a[bi] as number)}</b> {keys.length === 1 && <small>{when}</small>}</span>;
    });
    if (parts.every((x) => x == null)) return undefined;
    return <>peak {parts}</>;
  };
  const hasMssql = !!m?.mssql;
  const hasIis = !!m?.iis;

  return (
    <div className="col" style={{ gap: 16 }}>
      <div className="band band-4">
        <div data-accent="cpu">
          <div className="lb"><Cpu size={16} /> CPU</div>
          <div className="instr">
            <Gauge value={m?.cpu ?? null} warn={85} crit={95} size={96} />
            <div className="side">
              <div className="big">{h?.cpu_cores ?? "—"}<small> {h?.cpu_cores === 1 ? "thread" : "threads"}</small></div>
              {m?.load ? (
                <div className="sub" title="Load average over 1, 5 and 15 minutes">load <b>{m.load.map((x) => x.toFixed(2)).join("  ")}</b></div>
              ) : <div className="sub">No load average on this system</div>}
              <Spark values={short("cpu")} color="var(--accent-cpu)" max={100} height={22} />
            </div>
          </div>
        </div>
        <div data-accent="mem">
          <div className="lb"><Layers size={16} /> Memory</div>
          <div className="instr">
            <Gauge value={m ? ratio(m.mem_used, m.mem_total) : null} warn={90} crit={95} size={96} />
            <div className="side">
              <div className="big">{m ? bytes(m.mem_used) : "—"}</div>
              <div className="sub">of <b>{m ? bytes(m.mem_total) : "—"}</b>{m && m.swap_total > 0 ? <>, swap <b>{bytes(m.swap_used)}</b></> : ", no swap"}</div>
              <Spark values={short("mem_pct")} color="var(--accent-mem)" max={100} height={22} />
            </div>
          </div>
        </div>
        <div data-accent="net">
          <div className="lb"><Network size={16} /> Network</div>
          <div className="duo">
            <div title="Received"><ArrowDown size={16} color="var(--accent-net)" aria-label="Received" /><span className="v">{rate(m?.net_rx_bps)}</span><Spark values={short("net_rx")} color="var(--accent-net)" height={26} /></div>
            <div title="Sent"><ArrowUp size={16} color="var(--series-2)" aria-label="Sent" /><span className="v">{rate(m?.net_tx_bps)}</span><Spark values={short("net_tx")} color="var(--series-2)" height={26} /></div>
          </div>
          <div className="sub" style={{ marginTop: 6 }}>Physical interfaces only</div>
        </div>
        <div data-accent="up">
          <div className="lb"><Activity size={16} /> Uptime</div>
          <div className="big" style={{ margin: "8px 0 4px", fontSize: 34 }}>{duration(m?.uptime)}</div>
          <div className="sub">since <b>{h ? dateTime(h.boot_time * 1000) : "—"}</b></div>
          <div className="sub"><b>{m?.process_count ?? "—"}</b> processes</div>
        </div>
      </div>

      <div className="row">
        <h2>History</h2>
        <span className="small faint grow">Drag across a chart to zoom, double-click to go back</span>
        <Seg<Range> value={range} onChange={setRange} options={RANGES.map((r) => ({ value: r, label: r }))} />
      </div>

      <div className="grid grid-2 chart-grid">
        <ChartCard title="CPU usage" accent="cpu" peak={peakOf("cpu", pctFmt)} now={pct(m?.cpu)}>
          <TimeChart ts={ts} empty={empty} series={[{ label: "CPU", values: col("cpu"), color: "--accent-cpu" }]} fmt={pctFmt} yMax={100} thresholds={{ warn: 85, crit: 95 }} sync={sync} marks={marks ?? undefined} />
        </ChartCard>
        <ChartCard title="Memory usage" accent="mem" peak={peakOf("mem_pct", pctFmt)} now={m ? pct(ratio(m.mem_used, m.mem_total)) : "—"}>
          <TimeChart ts={ts} empty={empty} series={[{ label: "Memory", values: col("mem_pct"), color: "--accent-mem", detail: col("mem_used").map((v) => (v == null ? null : bytes(v))) }]} fmt={pctFmt} yMax={100} thresholds={{ warn: 90, crit: 95 }} sync={sync} marks={marks ?? undefined} />
        </ChartCard>
        {hasMssql && (
          <>
            <ChartCard title="SQL Server CPU" accent="sql" peak={peakOf("mssql_cpu", pctFmt)} now={pct(m?.mssql?.instances.reduce((a, i) => a + i.cpu, 0))}>
              <TimeChart ts={ts} empty={empty} series={[{ label: "SQL Server", values: col("mssql_cpu"), color: "--accent-sql" }]} fmt={pctFmt} yMax={100} sync={sync} />
            </ChartCard>
            <ChartCard title="SQL Server memory" accent="sql" peak={peakOf("mssql_mem", bytesFmt)} now={bytes(m?.mssql?.instances.reduce((a, i) => a + i.mem, 0))}>
              <TimeChart ts={ts} empty={empty} series={[{ label: "SQL Server", values: col("mssql_mem"), color: "--accent-sql" }]} fmt={bytesFmt} minTop={1048576} sync={sync} />
            </ChartCard>
          </>
        )}
        <ChartCard title="Network throughput" accent="net" defaultOpen={false} peak={peakOf(["net_rx", "net_tx"], rateFmt, ["↓ ", "↑ "])} now={<span style={{ fontSize: 15 }}>↓ {rate(m?.net_rx_bps)}&ensp;↑ {rate(m?.net_tx_bps)}</span>}>
          <TimeChart
            ts={ts}
            empty={empty}
            series={[
              { label: "Received", values: col("net_rx"), color: "--series-1" },
              { label: "Sent", values: col("net_tx"), color: "--series-2" },
            ]}
            fmt={rateFmt}
            minTop={1024}
            sync={sync}
          />
        </ChartCard>
        <ChartCard title="Disk I/O" accent="disk" defaultOpen={false} peak={peakOf(["disk_read", "disk_write"], rateFmt, ["R ", "W "])} now={<span style={{ fontSize: 15 }}>R {rate(m?.disk_read_bps)}&ensp;W {rate(m?.disk_write_bps)}</span>}>
          <TimeChart
            ts={ts}
            empty={empty}
            series={[
              { label: "Read", values: col("disk_read"), color: "--series-1" },
              { label: "Write", values: col("disk_write"), color: "--series-2" },
            ]}
            fmt={rateFmt}
            minTop={1024}
            sync={sync}
          />
        </ChartCard>
        {hasIis && (
          <>
            <ChartCard title="IIS worker CPU" accent="docker" defaultOpen={false} peak={peakOf("iis_cpu", pctFmt)} now={pct(m?.iis?.worker_cpu)}>
              <TimeChart ts={ts} empty={empty} series={[{ label: "w3wp", values: col("iis_cpu"), color: "--accent-docker" }]} fmt={pctFmt} yMax={100} sync={sync} />
            </ChartCard>
            <ChartCard title="IIS worker memory" accent="docker" defaultOpen={false} peak={peakOf("iis_mem", bytesFmt)} now={bytes(m?.iis?.worker_mem)}>
              <TimeChart ts={ts} empty={empty} series={[{ label: "w3wp", values: col("iis_mem"), color: "--accent-docker" }]} fmt={bytesFmt} minTop={1048576} sync={sync} />
            </ChartCard>
          </>
        )}
      </div>

      <div className="grid grid-2 stretch-row">
        <div className="card disks-card">
          <div className="card-head">
            <HardDrive size={18} />
            <h3>Disks</h3>
          </div>
          <div className="card-body col disks-body">
            {(m?.disks ?? []).length === 0 && <div className="muted small">No disk data yet.</div>}
            {m?.disks.map((d) => {
              const p = ratio(d.used, d.total);
              return (
                <div key={d.device + d.mount} className={`disk-tile col ${p >= 95 ? "crit" : p >= 85 ? "warn" : ""}`}>
                  <div className="row small">
                    <b className="mono" style={{ fontSize: 13 }}>{d.mount}</b>
                    <span className="faint ellipsis grow" title={`${d.device} · ${d.fs}`}>
                      {d.device} · {d.fs}
                    </span>
                    <span className="tnum nowrap">
                      {bytes(d.used)} / {bytes(d.total)}
                    </span>
                    <b className="tnum" style={{ width: 44, textAlign: "right" }}>{pct(p)}</b>
                  </div>
                  <Meter value={p} warn={85} crit={95} lg />
                  <div className="row small faint"><span>{bytes(Math.max(0, d.total - d.used))} free</span><span className="grow" /><span>{d.total ? pct(100 - p) : "—"} available</span></div>
                </div>
              );
            })}
          </div>
        </div>
        <div className="card">
          <div className="card-head">
            <Cpu size={18} />
            <h3>CPU cores</h3>
            <span className="spacer" />
            <span className="small muted">live, per logical core</span>
          </div>
          <div className="card-body">
            <div className="core-bars">
              {(m?.cpu_cores ?? []).map((c, i) => (
                <div key={i} title={`Core ${i}: ${pct(c)}`}>
                  <span style={{ height: `${Math.min(100, c)}%` }} />
                </div>
              ))}
            </div>
            <hr className="divider" style={{ margin: "16px 0" }} />
            <dl className="kv">
              <dt>Host</dt>
              <dd>{h?.hostname}</dd>
              <dt>OS</dt>
              <dd>
                {h?.os_name} {h?.os_version && `(${h.os_version})`}
              </dd>
              <dt>Kernel</dt>
              <dd>{h?.kernel || "—"}</dd>
              <dt>CPU</dt>
              <dd>
                {h?.cpu_model} · {h?.physical_cores ?? "?"} cores / {h?.cpu_cores} threads · {h?.arch}
              </dd>
              <dt>IP addresses</dt>
              <dd className="mono"><Ips list={h?.ips ?? []} /></dd>
              <dt>Agent</dt>
              <dd>
                v{h?.agent_version} · reports every {h?.interval_secs}s{s.remote && s.remote !== "local" ? ` · from ${s.remote}` : ""}
              </dd>
            </dl>
          </div>
        </div>
      </div>

      <ServerAlerts id={s.id} />
      <ProcessesCard id={s.id} online={s.online} />
    </div>
  );
}

function ServerAlerts({ id }: { id: string }) {
  const [view, setView] = useState<"active" | "all">("active");
  const { data } = usePoll(() => api<Alert[]>(`/alerts?state=${view}&server=${encodeURIComponent(id)}&limit=20`), [id, view], 20_000);
  return (
    <div className="card">
      <div className="card-head">
        <h3 className="grow">Alerts</h3>
        <Seg value={view} onChange={setView} options={[{ value: "active", label: "Active" }, { value: "all", label: "Recent" }]} />
        <Link to="/alerts" className="btn sm">All alerts</Link>
      </div>
      <div className="card-body">
        {!data ? null : data.length === 0 ? <div className="small muted">{view === "active" ? "No active alerts." : "No alerts recorded."}</div> : <AlertsTable rows={data} showServer={false} />}
      </div>
    </div>
  );
}

function ProcessesCard({ id, online }: { id: string; online: boolean }) {
  const [by, setBy] = useState<"cpu" | "mem">("cpu");
  const [loaded, setLoaded] = useState(false);
  const { data, loading, error, reload } = usePoll(() => (loaded && online ? rpc<any>(id, { op: "system_detail" }) : Promise.resolve(null)), [id, loaded, online]);
  const rows: any[] = (by === "cpu" ? data?.top_cpu : data?.top_mem) ?? [];
  return (
    <div className="card">
      <div className="card-head">
        <h3 className="grow">Top processes</h3>
        {loaded && <Seg value={by} onChange={setBy} options={[{ value: "cpu", label: "By CPU" }, { value: "mem", label: "By memory" }]} />}
        {loaded ? (
          <button className="icon-btn sm" onClick={reload} aria-label="Refresh" disabled={loading}>
            {loading ? <Spinner /> : <RefreshCw size={16} />}
          </button>
        ) : (
          <button className="btn tonal sm" onClick={() => setLoaded(true)} disabled={!online}>
            Load processes
          </button>
        )}
      </div>
      <div className="card-body">
        {!loaded && <div className="small muted">Process lists are fetched on demand to keep the agent light.</div>}
        {error && <ErrorBanner error={error} />}
        {loaded && loading && !data && <Loading label="Sampling processes…" />}
        {rows.length > 0 && (
          <div className="table-wrap">
            <Sorted rows={rows} acc={{ name: p => p.name, pid: p => p.pid, user: p => p.user, cpu: p => p.cpu, mem: p => p.mem }}>{(S) => (
<table className="table">
              <thead>
                <tr>
                  {S.th("name", "Process")}
                  {S.th("pid", "PID")}
                  {S.th("user", "User")}
                  {S.th("cpu", "CPU", "num")}
                  {S.th("mem", "Memory", "num")}
                </tr>
              </thead>
              <tbody>
                {S.rows.map((p) => (
                  <tr key={p.pid}>
                    <td className="mono">{p.name}</td>
                    <td className="tnum muted">{p.pid}</td>
                    <td className="muted">{p.user || "—"}</td>
                    <td className="num">{pct(p.cpu, 1)}</td>
                    <td className="num">{bytes(p.mem)}</td>
                  </tr>
                ))}
              </tbody>
            </table>
)}</Sorted>
          </div>
        )}
      </div>
    </div>
  );
}

const GROUPS: { key: string; label: string; icon: ReactNode; keys: string[] }[] = [
  { key: "docker", label: "Docker", icon: <BrandIcon brand="docker" size={17} />, keys: ["containers", "images", "volumes", "networks", "stacks", "cleanup"] },
  { key: "system", label: "System", icon: <Cog size={17} />, keys: ["services", "schedule", "syslogs"] },
];

/** Macs and Windows collect many temporary IPv6 addresses: show the useful ones first. */
function Ips({ list }: { list: string[] }) {
  const [all, setAll] = useState(false);
  if (!list.length) return <>—</>;
  const v4 = list.filter((x) => !x.includes(":"));
  const v6 = list.filter((x) => x.includes(":"));
  const show = all ? list : [...v4, ...v6.slice(0, v6.length > 3 ? 1 : 3)];
  const more = list.length - show.length;
  return <>{show.join(", ")}{(more > 0 || all) && <button className="lnk" style={{ marginLeft: 8, fontFamily: "var(--font)" }} onClick={() => setAll((a) => !a)}>{all ? "fewer" : `${more} more`}</button>}</>;
}

/** The software is there, but the agent's own user has no access to it yet. */
function NoAccess({ what }: { what: string }) {
  const cmd = "sudo monitorlab-agent upgrade";
  return (
    <div className="card card-pad col" style={{ gap: 12, maxWidth: 680 }}>
      <h3>{what} runs on this server, but the agent has no access to it</h3>
      <div>It was probably installed after the agent. Run this once on the server:</div>
      <div className="row" style={{ gap: 8 }}><pre className="code-block grow" style={{ margin: 0 }}>{cmd}</pre><CopyButton text={cmd} label="Copy command" /></div>
      <div className="small muted">It sets the agent up again with its current registration, gives it access to Docker and k3s, and restarts it. This page changes by itself within a minute.</div>
    </div>
  );
}

/** What is wrong, one line each. Long lists stay out of the way until they are opened. */
function Reasons({ list, critical, brief, link }: { list: string[]; critical: boolean; brief: boolean; link: (r: string) => (() => void) | null }) {
  const [all, setAll] = useState(false);
  const show = all ? list : list.slice(0, brief ? 1 : 4);
  const hidden = list.length - show.length;
  return (
    <div className={`banner reasons ${critical ? "crit" : "warn"}`}>
      <ul>
        {show.map((r) => {
          const go = link(r);
          return <li key={r} className={all ? "" : "one"} title={r}>{go ? <button className="lnk" onClick={go}>{r}</button> : r}</li>;
        })}
      </ul>
      {(all || hidden > 0 || list.some((r) => r.length > 150)) && <button className="btn sm" onClick={() => setAll((a) => !a)}>{all ? "Less" : hidden > 0 ? `${hidden} more` : "Show all"}</button>}
    </div>
  );
}

export function ServerPage() {
  const { id = "" } = useParams();
  const [params, setParams] = useSearchParams();
  const { can } = useAuth();
  const { data: s, error, reload } = usePoll(() => api<Server>(`/servers/${id}`), [id], 5_000);

  const tabs = useMemo(() => {
    const caps = s?.hello?.capabilities;
    const t: { key: string; label: string; icon: ReactNode; show: boolean }[] = [
      { key: "overview", label: "Overview", icon: <Activity size={17} />, show: true },
      { key: "containers", label: "Containers", icon: <BrandIcon brand="docker" size={17} />, show: !!caps?.docker && can("docker.view") },
      { key: "images", label: "Images", icon: <Layers size={17} />, show: !!caps?.docker && can("docker.view") },
      { key: "volumes", label: "Volumes", icon: <HardDrive size={17} />, show: !!caps?.docker && can("docker.view") },
      { key: "networks", label: "Networks", icon: <Network size={17} />, show: !!caps?.docker && can("docker.view") },
      { key: "stacks", label: "Stacks", icon: <Layers3 size={17} />, show: !!caps?.docker && can("docker.view") },
      { key: "cleanup", label: "Storage & cleanup", icon: <Sparkles size={17} />, show: !!caps?.docker && can("docker.view") },
      { key: "docker-setup", label: "Docker", icon: <BrandIcon brand="docker" size={17} />, show: !caps?.docker && !!caps?.docker_blocked && can("docker.view") },
      { key: "k8s-setup", label: "Kubernetes", icon: <BrandIcon brand="kubernetes" size={17} />, show: !caps?.kubernetes && !!caps?.kubernetes_blocked && can("k8s.view") },
      { key: "k8s", label: "Kubernetes", icon: <BrandIcon brand="kubernetes" size={17} />, show: !!caps?.kubernetes && can("k8s.view") },
      { key: "services", label: "Services", icon: <Cog size={17} />, show: !!caps?.services && can("services.view") },
      { key: "schedule", label: "Scheduled", icon: <CalendarClock size={17} />, show: !!caps?.schedule && can("services.view") },
      { key: "syslogs", label: s?.hello?.os === "windows" ? "Event Log" : "System logs", icon: <ScrollText size={17} />, show: !!caps?.system_logs && can("logs.view") },
      { key: "alerts", label: "Alerts", icon: <BellRing size={17} />, show: true },
      { key: "shell", label: s?.hello?.os === "windows" ? "PowerShell" : "Shell", icon: s?.hello?.os === "windows" ? <BrandIcon brand="powershell" size={17} /> : <SquareTerminal size={17} />, show: !!caps?.host_shell && can("shell.host") },
      { key: "postgres", label: "PostgreSQL", icon: <BrandIcon brand="postgresql" size={17} />, show: !!caps?.postgres && can("postgres.view") },
      { key: "mssql", label: "SQL Server", icon: <BrandIcon brand="sqlserver" size={17} />, show: !!caps?.mssql && can("mssql.view") },
      { key: "iis", label: "IIS", icon: <BrandIcon brand="iis" size={19} />, show: !!caps?.iis && can("iis.view") },
    ];
    return t.filter((x) => x.show);
  }, [s, can]);

  if (error && !s) return <div className="page"><ErrorBanner error={error} onRetry={reload} /></div>;
  if (!s) return <Loading />;

  const tab = tabs.some((t) => t.key === params.get("tab")) ? params.get("tab")! : "overview";
  const setTab = (k: string) => setParams(k === "overview" ? {} : { tab: k }, { replace: true });
  // Related sections share one tab, with a second row below it.
  const top: { key: string; label: string; icon: ReactNode; items: typeof tabs }[] = [];
  for (const t of tabs) {
    const g = GROUPS.find((g) => g.keys.includes(t.key));
    const at = g && top.find((x) => x.key === g.key);
    if (at) at.items.push(t);
    else top.push(g ? { key: g.key, label: g.label, icon: g.icon, items: [t] } : { key: t.key, label: t.label, icon: t.icon, items: [t] });
  }
  const cur = top.find((g) => g.items.some((i) => i.key === tab));
  const m = s.latest;
  const caps = s.hello?.capabilities;

  return (
    <div className="page">
      <div className="page-head" style={{ paddingBottom: 8 }}>
        <div className="grow">
          <div className="crumbs">
            <Link to="/">Overview</Link>
            <ChevronRight size={14} />
            <span>{s.name}</span>
          </div>
          <div className="row srv-title" style={{ gap: 14 }}>
            <div className="os" style={{ flex: "none", width: 40, height: 40, borderRadius: 8, background: "var(--surface-2)", display: "grid", placeItems: "center", color: "var(--text-2)" }}>
              <OsIcon os={s.hello?.os} name={s.hello?.os_name} size={24} />
            </div>
            <div style={{ minWidth: 0 }}>
              <h1 style={{ overflowWrap: "anywhere" }}>{s.name}</h1>
              <div className="sub small">
                {s.hello ? `${s.hello.hostname}, ${s.hello.os_name}` : "No agent data yet"}
                {m?.docker && `, ${m.docker.running} of ${m.docker.total} containers running`}
                {m?.k8s && `, ${m.k8s.pods_running} of ${m.k8s.pods} pods running`}
              </div>
            </div>
            <StatusChip status={s.status} />
          </div>
        </div>
      </div>

      {!s.online && (
        <div className="banner warn" style={{ marginBottom: 16 }}>
          {s.enrolled
            ? `The agent is offline (last seen ${s.last_seen_at ? dateTime(s.last_seen_at) : "never"}). Charts show stored history; live actions are unavailable.`
            : "This server has not enrolled yet. Run the installer shown in Servers & agents."}
        </div>
      )}
      {s.maintenance_until && (
        <div className="banner" style={{ marginBottom: 12 }}>
          <Wrench size={15} style={{ verticalAlign: "-2px" }} /> Maintenance: alert notifications for this server are paused until {dateTime(s.maintenance_until)}.
        </div>
      )}
      {s.reasons.length > 0 && (
        <Reasons
          list={s.reasons}
          critical={s.status === "critical"}
          brief={tab !== "overview"}
          link={(r) =>
            r.includes("service(s) failed") && tabs.some((t) => t.key === "services") ? () => setParams({ tab: "services", f: "failed" }, { replace: true })
              : /Kubernetes|too much memory|TLS certificate/.test(r) && tabs.some((t) => t.key === "k8s") && (caps?.k8s_level ?? 0) >= 2 ? () => setParams({ tab: "k8s", k: "health" }, { replace: true })
              : null
          }
        />
      )}

      <div className="tabs" role="tablist">
        {top.map((g) => (
          <button key={g.key} className={g === cur ? "on" : ""} onClick={() => g !== cur && setTab(g.items[0].key)} role="tab" aria-selected={g === cur}>
            {g.items.length === 1 ? g.items[0].icon : g.icon}
            {g.items.length === 1 ? g.items[0].label : g.label}
            {g.key === "docker" && m?.docker && <span className="badge">{m.docker.running}</span>}
          </button>
        ))}
      </div>
      {cur && cur.items.length > 1 && (
        <div className="subtabs" role="tablist" aria-label={cur.label}>
          {cur.items.map((t) => (
            <button key={t.key} className={tab === t.key ? "on" : ""} onClick={() => setTab(t.key)} role="tab" aria-selected={tab === t.key}>{t.label}</button>
          ))}
        </div>
      )}

      {tab === "docker-setup" && <NoAccess what="Docker" />}
      {tab === "k8s-setup" && <NoAccess what="Kubernetes (k3s)" />}
      {tab === "overview" && <OverviewTab s={s} />}
      {tab === "containers" && <ContainersTab s={s} />}
      {tab === "images" && <ImagesTab s={s} />}
      {tab === "volumes" && <VolumesTab s={s} />}
      {tab === "networks" && <NetworksTab s={s} />}
      {tab === "cleanup" && <CleanupTab s={s} />}
      {tab === "mssql" && <MssqlTab s={s} />}
      {tab === "postgres" && <PostgresTab s={s} />}
      {tab === "iis" && <IisTab s={s} />}
      {tab === "k8s" && <KubernetesTab s={s} />}
      {tab === "stacks" && <StacksTab s={s} />}
      {tab === "alerts" && (
        <div className="col" style={{ gap: 16 }}>
          <RulesCard serverId={s.id} />
          <MaintenanceCard target={s.id} />
        </div>
      )}
      {tab === "services" && <ServicesTab s={s} />}
      {tab === "schedule" && <ScheduleTab s={s} />}
      {tab === "shell" && <HostTerminal serverId={s.id} windows={s?.hello?.os === "windows"} hostName={s.name} />}
      {tab === "syslogs" && <SystemLogsTab s={s} />}
    </div>
  );
}
