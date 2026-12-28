import { useEffect, useMemo, useState } from "react";
import { Link } from "react-router-dom";
import { ChevronDown, Plus, ServerCog, ServerOff, TriangleAlert } from "lucide-react";
import { useServers } from "../servers";
import { Layers } from "lucide-react";
import { useAuth } from "../auth";
import { ErrorBanner, Loading, SearchBox, Seg, StatusChip, useFolded } from "../components/ui";
import { Gauge } from "../components/Gauge";
import { OsIcon, BrandIcon } from "../components/OsIcon";
import { ago, duration, pct, ratio } from "../format";
import type { Server, Tag } from "../types";
import { StatusDot, TagChip } from "../components/Tag";

type Filter = "all" | "issues" | "linux" | "windows";

function Dial({ value, label, warn, crit, accent }: { value: number; label: string; warn: number; crit: number; accent: string }) {
  return (
    <div className="dial" data-accent={accent} title={`${label} ${pct(value, 1)}`}>
      <Gauge value={value} warn={warn} crit={crit} />
      <span className="cap">{label}</span>
    </div>
  );
}

/** The system disk by default (C:\\ or /); hovering the gauge scrolls through the other disks. */
function DiskRing({ s }: { s: Server }) {
  const disks = s.latest?.disks ?? [];
  const order = useMemo(() => {
    const pi = disks.findIndex((d) => d.mount === "/" || d.mount.toUpperCase().startsWith("C:"));
    const first = pi >= 0 ? pi : Math.max(0, disks.findIndex((d) => !d.removable));
    return [first, ...disks.map((_, i) => i).filter((i) => i !== first)];
  }, [disks.map((d) => d.mount).join("|")]); // eslint-disable-line react-hooks/exhaustive-deps
  const [pos, setPos] = useState(0);
  const [hover, setHover] = useState(false);
  useEffect(() => {
    if (!hover || order.length < 2) return;
    const t = window.setInterval(() => setPos((p) => (p + 1) % order.length), 1300);
    return () => window.clearInterval(t);
  }, [hover, order.length]);
  if (disks.length === 0) return <Dial value={0} label="Disk" accent="net" warn={85} crit={95} />;
  const d = disks[order[Math.min(pos, order.length - 1)]];
  const short = d.mount.length > 7 ? "…" + d.mount.slice(-6) : d.mount;
  return (
    <div className="dial disk" data-accent="net" onMouseEnter={() => setHover(true)} onMouseLeave={() => { setHover(false); setPos(0); }} title={disks.map((x) => `${x.mount} ${pct(ratio(x.used, x.total))}`).join("\n")}>
      <Gauge key={d.mount} value={ratio(d.used, d.total)} warn={85} crit={95} />
      <span className="cap">{short}</span>
      {order.length > 1 && (
        <span className="disk-dots" aria-hidden>
          {order.map((_, i) => <i key={i} className={i === pos ? "on" : ""} />)}
        </span>
      )}
    </div>
  );
}

function osTone(s: Server) {
  const os = s.hello?.os;
  if (os === "windows") return "os-win";
  if (os === "macos") return "os-mac";
  const n = (s.hello?.os_name ?? "").toLowerCase();
  if (n.includes("ubuntu")) return "os-ubuntu";
  if (n.includes("debian")) return "os-debian";
  if (n.includes("red hat") || n.includes("rhel") || n.includes("centos") || n.includes("rocky") || n.includes("alma") || n.includes("fedora")) return "os-rhel";
  return "os-linux";
}

function ServerCard({ s, tags }: { s: Server; tags: Tag[] }) {
  const m = s.latest;
  const mem = m ? ratio(m.mem_used, m.mem_total) : 0;
  const caps = s.hello?.capabilities;
  const mine = tags.filter((t) => s.tags?.includes(t.id));
  const issues = s.reasons.length;
  const k8sBad = !!(m?.k8s && (m.k8s.pods_failing > 0 || m.k8s.nodes_ready < m.k8s.nodes));
  return (
    <Link to={`/servers/${s.id}`} className={`srv ${s.status} ${s.online ? "" : "offline"} ${osTone(s)}`}>
      <div className="srv-head">
        <div className={`srv-os ${osTone(s)}`}>
          <OsIcon os={s.hello?.os} name={s.hello?.os_name} size={24} />
          <span className={`pip ${s.status}`} title={s.status} />
        </div>
        <div className="grow" style={{ minWidth: 0 }}>
          <div className="srv-name ellipsis" title={s.name}>{s.name}</div>
          <div className="small muted ellipsis">
            {s.hello ? s.hello.os_name : s.token_pending ? "Waiting for the agent to enroll" : "Not enrolled"}
            {s.is_local && ", hub host"}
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
        <div className="dials">
          <Dial value={m.cpu} label="CPU" accent="cpu" warn={85} crit={95} />
          <Dial value={mem} label="Memory" accent="mem" warn={90} crit={95} />
          <DiskRing s={s} />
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
          <span className="mini" title="Containers running / total"><BrandIcon brand="docker" size={14} /> {m?.docker ? `${m.docker.running}/${m.docker.total}` : ""}</span>
        )}
        {caps?.kubernetes && (
          <span className={`mini ${k8sBad ? "bad" : ""}`} title="Kubernetes pods running / total"><BrandIcon brand="kubernetes" size={13} /> {m?.k8s ? `${m.k8s.pods_running}/${m.k8s.pods}` : ""}</span>
        )}
        {caps?.iis && (
          <span className="mini" title="IIS sites started / total"><BrandIcon brand="iis" size={15} /> {m?.iis ? `${m.iis.sites_started}/${m.iis.sites_total}` : ""}</span>
        )}
        {caps?.mssql && <span className="mini" title="SQL Server"><BrandIcon brand="sqlserver" size={13} /> SQL</span>}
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

  const fold = useFolded("monitorlab.overview.closed");
  // While searching or filtering, a closed group would hide the matches.
  const searching = !!q.trim() || filter !== "all" || tagSel !== null;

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
        </div>
        {can("servers.manage") && (
          <Link to="/admin/servers?add=1" className="btn filled">
            <Plus size={18} /> Add server
          </Link>
        )}
      </div>
      {error && <ErrorBanner error={error} onRetry={reload} />}

      <div className="fleet band">
        <div className="fleet-main">
          <div className="fleet-donut">
            <svg viewBox="0 0 84 84" width="76" height="76" aria-hidden>
              <circle cx="42" cy="42" r="34" className="seg-bg" />
              {(() => {
                const c = 2 * Math.PI * 34;
                const tot = Math.max(1, counts.total);
                const parts = ([["g", counts.ok], ["w", counts.warn], ["o", counts.offline]] as [string, number][]).filter((x) => x[1] > 0);
                let off = 0;
                return parts.map(([k, n]) => {
                  const len = (n / tot) * c;
                  const el = <circle key={k} cx="42" cy="42" r="34" className={`seg ${k}`} strokeDasharray={`${Math.max(1, len - (parts.length > 1 ? 3 : 0))} ${c}`} strokeDashoffset={-off} transform="rotate(-90 42 42)" />;
                  off += len;
                  return el;
                });
              })()}
            </svg>
            <div className="mid"><b className="tnum">{counts.total}</b></div>
          </div>
          <div>
            <div style={{ fontWeight: 600 }}>{counts.total === 1 ? "server" : "servers"}</div>
            <div className="small muted">{counts.warn + counts.offline === 0 ? "all healthy" : `${counts.warn + counts.offline} not healthy`}</div>
          </div>
        </div>
        {([["good", counts.ok, "healthy"], ["warn", counts.warn, "need attention"], ["off", counts.offline, "offline or pending"]] as [string, number, string][]).map(([k, n, l]) => (
          <div key={k} className={`ftile ${k} ${n ? "" : "zero"}`}><b>{n}</b><span><i />{l}</span></div>
        ))}
      </div>

      <div className="row wrap filter-bar" style={{ marginBottom: 14, gap: 12 }}>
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
        {grouped && sections.length > 1 && !searching && (
          <button className="btn sm" onClick={() => fold.set(sections.some((x) => !fold.has(x.key)) ? sections.map((x) => x.key) : [])}>
            {sections.some((x) => !fold.has(x.key)) ? "Close all" : "Open all"}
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
        sections.map((sec) => {
          const headed = sections.length > 1 || !!sec.tag;
          const open = !headed || searching || !fold.has(sec.key);
          const bad = sec.items.filter((x) => x.status === "critical" || x.status === "warning").length;
          return (
          <section key={sec.key} className="srv-section">
            {headed && (
              <h2 className="srv-section-h">
                <button className="fold" aria-expanded={open} disabled={searching} onClick={() => fold.toggle(sec.key)} title={open ? "Close this group" : "Open this group"}>
                  <ChevronDown size={18} className="chev" />
                  {sec.tag ? <TagChip tag={sec.tag} /> : <span>Untagged</span>}
                  <span className="small muted">{sec.items.length} server{sec.items.length === 1 ? "" : "s"}</span>
                  {bad > 0 && <span className="small" style={{ color: "var(--warn-text)" }}>{bad} need{bad === 1 ? "s" : ""} attention</span>}
                </button>
                {!open && (
                  <span className="fold-list">
                    {sec.items.map((s) => <Link key={s.id} to={`/servers/${s.id}`}><StatusDot s={s} />{s.name}</Link>)}
                  </span>
                )}
              </h2>
            )}
            {open && (
              <div className="server-grid">
                {sec.items.map((s) => (
                  <ServerCard key={s.id} s={s} tags={sec.tag ? tags.filter((t) => t.id !== sec.tag!.id) : tags} />
                ))}
              </div>
            )}
          </section>
          );
        })
      )}
    </div>
  );
}
