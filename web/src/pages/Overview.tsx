import { useMemo, useState } from "react";
import { Link } from "react-router-dom";
import { Box, Boxes, CircleCheck, CloudOff, Database, Globe, Plus, ServerCog, ServerOff, TriangleAlert } from "lucide-react";
import { useServers } from "../servers";
import { Layers } from "lucide-react";
import { useAuth } from "../auth";
import { ErrorBanner, Loading, SearchBox, Seg, StatusChip } from "../components/ui";
import { OsIcon } from "../components/OsIcon";
import { ago, duration, pct, ratio } from "../format";
import type { Server, Tag } from "../types";
import { TagChip } from "../components/Tag";

type Filter = "all" | "issues" | "linux" | "windows";

function maxDisk(s: Server) {
  const d = s.latest?.disks ?? [];
  return d.reduce((m, x) => Math.max(m, ratio(x.used, x.total)), 0);
}

/** A circular gauge with the value in the middle; the colour follows the thresholds. */
function Ring({ value, label, warn, crit }: { value: number; label: string; warn: number; crit: number }) {
  const v = Math.max(0, Math.min(100, value));
  const r = 19;
  const c = 2 * Math.PI * r;
  const tone = v >= crit ? "crit" : v >= warn ? "warn" : "ok";
  return (
    <div className={`ring ${tone}`} title={`${label} ${pct(value)}`}>
      <svg viewBox="0 0 48 48" width="52" height="52" aria-hidden>
        <circle cx="24" cy="24" r={r} className="track" />
        <circle cx="24" cy="24" r={r} className="arc" strokeDasharray={`${(v / 100) * c} ${c}`} transform="rotate(-90 24 24)" />
      </svg>
      <span className="num tnum">{Math.round(v)}</span>
      <span className="lab">{label}</span>
    </div>
  );
}

function ServerCard({ s, tags }: { s: Server; tags: Tag[] }) {
  const m = s.latest;
  const mem = m ? ratio(m.mem_used, m.mem_total) : 0;
  const disk = maxDisk(s);
  const caps = s.hello?.capabilities;
  const mine = tags.filter((t) => s.tags?.includes(t.id));
  const issues = s.reasons.length;
  const k8sBad = !!(m?.k8s && (m.k8s.pods_failing > 0 || m.k8s.nodes_ready < m.k8s.nodes));
  return (
    <Link to={`/servers/${s.id}`} className={`srv ${s.status} ${s.online ? "" : "offline"}`}>
      <div className="srv-head">
        <div className="srv-os">
          <OsIcon os={s.hello?.os} size={22} />
          <span className={`pip ${s.status}`} title={s.status} />
        </div>
        <div className="grow" style={{ minWidth: 0 }}>
          <div className="srv-name ellipsis" title={s.name}>{s.name}</div>
          <div className="small muted ellipsis">
            {s.hello ? s.hello.os_name : s.token_pending ? "Waiting for the agent to enroll" : "Not enrolled"}
            {s.is_local && " · hub host"}
          </div>
        </div>
        {s.status !== "ok" && <StatusChip status={s.status} />}
      </div>

      {mine.length > 0 && (
        <div className="srv-tags">
          {mine.map((t) => (
            <TagChip key={t.id} tag={t} size="sm" />
          ))}
        </div>
      )}

      {s.online && m ? (
        <div className="rings">
          <Ring value={m.cpu} label="CPU" warn={85} crit={95} />
          <Ring value={mem} label="RAM" warn={90} crit={95} />
          <Ring value={disk} label="Disk" warn={85} crit={95} />
        </div>
      ) : (
        <div className="small muted srv-idle">{s.enrolled ? `Last seen ${ago(s.last_seen_at)}` : "Install the agent from Servers & agents to start monitoring."}</div>
      )}

      {issues > 0 && (
        <div className={`srv-issue ${s.status === "critical" ? "crit" : "warn"}`} title={s.reasons.join("\n")}>
          <TriangleAlert size={14} />
          <span className="ellipsis">{s.reasons[0]}</span>
          {issues > 1 && <b>+{issues - 1}</b>}
        </div>
      )}

      <div className="srv-foot">
        {caps?.docker && (
          <span className="mini" title="Containers running / total"><Box size={13} /> {m?.docker ? `${m.docker.running}/${m.docker.total}` : ""}</span>
        )}
        {caps?.kubernetes && (
          <span className={`mini ${k8sBad ? "bad" : ""}`} title="Kubernetes pods running / total"><Boxes size={13} /> {m?.k8s ? `${m.k8s.pods_running}/${m.k8s.pods}` : ""}</span>
        )}
        {caps?.iis && (
          <span className="mini" title="IIS sites started / total"><Globe size={13} /> {m?.iis ? `${m.iis.sites_started}/${m.iis.sites_total}` : ""}</span>
        )}
        {caps?.mssql && <span className="mini" title="SQL Server"><Database size={13} /></span>}
        <span className="spacer" />
        {s.online && m && <span className="tnum small muted">up {duration(m.uptime)}</span>}
      </div>
    </Link>
  );
}

export function Overview() {
  const { servers, error, reload, tags } = useServers();
  const { can } = useAuth();
  const [q, setQ] = useState("");
  const [filter, setFilter] = useState<Filter>("all");
  const [tagSel, setTagSel] = useState<number | null>(null);
  const [grouped, setGrouped] = useState<boolean>(() => localStorage.getItem("ml.group") !== "0");
  const toggleGroup = () => setGrouped((g) => { try { localStorage.setItem("ml.group", g ? "0" : "1"); } catch {} return !g; });

  const counts = useMemo(() => {
    const c = { total: 0, ok: 0, warn: 0, offline: 0 };
    for (const s of servers ?? []) {
      c.total++;
      if (s.status === "ok") c.ok++;
      else if (s.status === "warning" || s.status === "critical") c.warn++;
      else c.offline++;
    }
    return c;
  }, [servers]);

  const list = useMemo(() => {
    const needle = q.trim().toLowerCase();
    return (servers ?? []).filter((s) => {
      if (filter === "issues" && !["warning", "critical", "offline"].includes(s.status)) return false;
      if (filter === "linux" && s.hello?.os !== "linux") return false;
      if (filter === "windows" && s.hello?.os !== "windows") return false;
      if (tagSel !== null && !s.tags?.includes(tagSel)) return false;
      if (!needle) return true;
      return [s.name, s.hello?.hostname, s.hello?.os_name, ...(s.hello?.ips ?? [])].some((x) => x?.toLowerCase().includes(needle));
    });
  }, [servers, q, filter, tagSel]);

  const sections = useMemo(() => {
    if (!grouped || tags.length === 0) return [{ key: "all", tag: null as Tag | null, items: list }];
    const out: { key: string; tag: Tag | null; items: Server[] }[] = [];
    for (const t of tags) {
      const items = list.filter((s) => s.tags?.includes(t.id));
      if (items.length) out.push({ key: `t${t.id}`, tag: t, items });
    }
    const rest = list.filter((s) => !s.tags?.length);
    if (rest.length) out.push({ key: "none", tag: null, items: rest });
    return out;
  }, [list, tags, grouped]);

  if (!servers && !error) return <Loading />;

  return (
    <div className="page">
      <div className="page-head">
        <div className="grow">
          <h1>Overview</h1>
          <div className="sub">All monitored servers, refreshed every 5 seconds</div>
        </div>
        {can("servers.manage") && (
          <Link to="/admin/servers?add=1" className="btn filled">
            <Plus size={18} /> Add server
          </Link>
        )}
      </div>
      {error && <ErrorBanner error={error} onRetry={reload} />}

      <div className="fleet card">
        <div className="fleet-nums">
          <div><span className="big tnum">{counts.total}</span><span className="small muted">servers</span></div>
          <div className="good"><CircleCheck size={16} /><span className="big tnum">{counts.ok}</span><span className="small">healthy</span></div>
          <div className={counts.warn ? "warn" : "dim"}><TriangleAlert size={16} /><span className="big tnum">{counts.warn}</span><span className="small">need attention</span></div>
          <div className={counts.offline ? "off" : "dim"}><CloudOff size={16} /><span className="big tnum">{counts.offline}</span><span className="small">offline / pending</span></div>
        </div>
        <div className="fleet-bar" aria-hidden>
          {counts.ok > 0 && <i className="g" style={{ flex: counts.ok }} />}
          {counts.warn > 0 && <i className="w" style={{ flex: counts.warn }} />}
          {counts.offline > 0 && <i className="o" style={{ flex: counts.offline }} />}
        </div>
      </div>

      <div className="row wrap" style={{ marginBottom: 16, gap: 12 }}>
        <SearchBox value={q} onChange={setQ} placeholder="Search by name, host or IP" />
        <Seg<Filter>
          value={filter}
          onChange={setFilter}
          options={[
            { value: "all", label: "All" },
            { value: "issues", label: "Needs attention" },
            { value: "linux", label: "Linux" },
            { value: "windows", label: "Windows" },
          ]}
        />
        {tags.length > 0 && (
          <button className={`btn sm ${grouped ? "tonal" : ""}`} onClick={toggleGroup} title="Group servers by tag">
            <Layers size={16} /> Group by tag
          </button>
        )}
      </div>
      {tags.length > 0 && (
        <div className="tag-row">
          <button className={`tag-chip md click ${tagSel === null ? "active" : ""}`} style={{ "--tag": "#64748b" } as React.CSSProperties} onClick={() => setTagSel(null)}>
            All <span className="n">{servers?.length ?? 0}</span>
          </button>
          {tags.map((t) => (
            <TagChip key={t.id} tag={t} count={t.servers.length} active={tagSel === t.id} onClick={() => setTagSel(tagSel === t.id ? null : t.id)} />
          ))}
        </div>
      )}

      {list.length === 0 ? (
        <div className="card">
          <div className="empty">
            <div className="ico">{servers?.length ? <ServerOff size={26} /> : <ServerCog size={26} />}</div>
            <h3>{servers?.length ? "No servers match" : "No servers yet"}</h3>
            <div className="small">
              {servers?.length ? "Try a different search or filter." : "Add a server and run the one-line installer on it. The agent connects out to this hub — no inbound ports needed."}
            </div>
          </div>
        </div>
      ) : (
        sections.map((sec) => (
          <section key={sec.key} className="srv-section">
            {(sections.length > 1 || sec.tag) && (
              <h2 className="srv-section-h" style={{ "--tag": sec.tag?.color ?? "#64748b" } as React.CSSProperties}>
                {sec.tag ? <TagChip tag={sec.tag} /> : <span className="small muted">Untagged</span>}
                <span className="small muted">{sec.items.length} server{sec.items.length === 1 ? "" : "s"}</span>
                {sec.items.some((x) => x.status === "critical" || x.status === "warning") && (
                  <span className="small" style={{ color: "var(--warn-text)" }}>{sec.items.filter((x) => x.status === "critical" || x.status === "warning").length} need attention</span>
                )}
              </h2>
            )}
            <div className="server-grid">
              {sec.items.map((s) => (
                <ServerCard key={s.id} s={s} tags={sec.tag ? tags.filter((t) => t.id !== sec.tag!.id) : tags} />
              ))}
            </div>
          </section>
        ))
      )}
    </div>
  );
}
