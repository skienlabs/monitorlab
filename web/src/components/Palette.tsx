import { ReactNode, useEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { useLocation, useNavigate } from "react-router-dom";
import { Bell, BellRing, Boxes, Globe2, HeartPulse, History, LayoutGrid, ScrollText, Search, Server as ServerIcon, ShieldCheck, SlidersHorizontal, SquareTerminal, UserRound, Users } from "lucide-react";
import { api } from "../api";
import { useAuth } from "../auth";
import { useServers } from "../servers";
import { BrandIcon } from "./OsIcon";

interface Item {
  label: string;
  hint: string;
  to: string;
  icon: ReactNode;
  words?: string;
}

/** Letters in order, not necessarily next to each other; whole words first. */
function score(q: string, text: string): number {
  const t = text.toLowerCase();
  const i = t.indexOf(q);
  if (i >= 0) return 1000 - i - (t[i - 1] && /[a-z0-9]/.test(t[i - 1]) ? 50 : 0) - t.length / 100;
  let p = -1, gaps = 0;
  for (const c of q) {
    const n = t.indexOf(c, p + 1);
    if (n < 0) return -1;
    if (p >= 0) gaps += n - p - 1;
    p = n;
  }
  return 300 - gaps * 8;
}

/** Ctrl+K: jump to a server, one of its sections, or a page. */
export function Palette() {
  const [open, setOpen] = useState(false);
  const [q, setQ] = useState("");
  const [sel, setSel] = useState(0);
  const [mons, setMons] = useState<{ id: number; name: string; target: string }[]>([]);
  const { servers } = useServers();
  const { can } = useAuth();
  const nav = useNavigate();
  const loc = useLocation();
  const list = useRef<HTMLUListElement>(null);
  const mac = /Mac|iPhone|iPad/.test(navigator.userAgent);

  useEffect(() => {
    const k = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "k") {
        e.preventDefault();
        setOpen((o) => !o);
      } else if (e.key === "Escape") setOpen(false);
    };
    window.addEventListener("keydown", k);
    return () => window.removeEventListener("keydown", k);
  }, []);
  useEffect(() => setOpen(false), [loc.pathname, loc.search]);
  useEffect(() => {
    if (!open) return;
    setQ("");
    setSel(0);
    api("/monitors").then(setMons).catch(() => {});
  }, [open]);

  const items = useMemo(() => {
    const out: Item[] = [];
    const cur = loc.pathname.match(/^\/servers\/([^/]+)/)?.[1];
    const sv = [...(servers ?? [])].sort((a, b) => Number(b.id === cur) - Number(a.id === cur));
    for (const s of sv) out.push({ label: s.name, hint: s.online ? "Server" : "Server, offline", to: `/servers/${s.id}`, icon: <ServerIcon size={17} />, words: `${s.hello?.hostname ?? ""} ${(s.hello?.ips ?? []).join(" ")}` });
    out.push(
      { label: "Overview", hint: "Page", to: "/", icon: <LayoutGrid size={17} /> },
      { label: "Alerts", hint: "Page", to: "/alerts", icon: <Bell size={17} /> },
      { label: "Uptime", hint: "Page", to: "/uptime", icon: <Globe2 size={17} /> },
    );
    if (can("alerts.manage")) out.push({ label: "Alert settings", hint: "Page", to: "/admin/alerts", icon: <BellRing size={17} /> });
    if (can("servers.manage")) out.push({ label: "Servers & agents", hint: "Page", to: "/admin/servers", icon: <ServerIcon size={17} /> });
    if (can("users.manage")) out.push(
      { label: "Users", hint: "Page", to: "/admin/users", icon: <Users size={17} /> },
      { label: "Roles", hint: "Page", to: "/admin/roles", icon: <ShieldCheck size={17} />, words: "permissions" },
      { label: "General settings", hint: "Page", to: "/admin/general", icon: <SlidersHorizontal size={17} />, words: "branding logo name" },
    );
    if (can("audit.view")) out.push({ label: "Audit log", hint: "Page", to: "/admin/audit", icon: <ScrollText size={17} /> });
    out.push({ label: "Profile", hint: "Page", to: "/account", icon: <UserRound size={17} />, words: "password sessions photo" });
    for (const s of sv) {
      const c = s.hello?.capabilities;
      const add = (label: string, tab: string, icon: ReactNode) => out.push({ label: `${label}, ${s.name}`, hint: "Section", to: `/servers/${s.id}?tab=${tab}`, icon });
      if (!s.online || !c) continue;
      if (c.docker && can("docker.view")) {
        add("Containers", "containers", <BrandIcon brand="docker" size={17} />);
        add("Storage & cleanup", "cleanup", <BrandIcon brand="docker" size={17} />);
      }
      if (c.kubernetes && can("k8s.view")) {
        add("Kubernetes pods", "k8s&k=pods", <Boxes size={17} />);
        add("Kubernetes health", "k8s&k=health", <HeartPulse size={17} />);
        add("Kubernetes changes", "k8s&k=timeline", <History size={17} />);
      }
      if (c.mssql && can("mssql.view")) add("SQL Server", "mssql", <BrandIcon brand="sqlserver" size={17} />);
      if (c.host_shell && can("shell.host")) add("Shell", "shell", <SquareTerminal size={17} />);
    }
    for (const m of mons) out.push({ label: m.name, hint: "Uptime monitor", to: `/uptime/${m.id}`, icon: <Globe2 size={17} />, words: m.target });
    return out;
  }, [servers, mons, can, loc.pathname]);

  const found = useMemo(() => {
    const n = q.trim().toLowerCase();
    if (!n) return items.slice(0, 14);
    return items
      .map((i) => ({ i, s: Math.max(score(n, i.label), i.words && i.words.toLowerCase().includes(n) ? 500 : -1) }))
      .filter((x) => x.s > 0)
      .sort((a, b) => b.s - a.s)
      .slice(0, 30)
      .map((x) => x.i);
  }, [items, q]);
  useEffect(() => setSel(0), [q]);
  useEffect(() => list.current?.querySelector('[aria-selected="true"]')?.scrollIntoView({ block: "nearest" }), [sel]);
  const go = (i?: Item) => {
    if (!i) return;
    setOpen(false);
    nav(i.to);
  };
  return (
    <>
      <button className="pal-btn" onClick={() => setOpen(true)} aria-label="Search">
        <Search size={16} /> <span>Go to…</span> <kbd>{mac ? "⌘K" : "Ctrl K"}</kbd>
      </button>
      {open && createPortal(
        <div className="scrim pal-scrim" onMouseDown={(e) => e.target === e.currentTarget && setOpen(false)}>
          <div className="pal" role="dialog" aria-modal="true" aria-label="Go to">
            <input
              autoFocus
              value={q}
              onChange={(e) => setQ(e.target.value)}
              placeholder="Server, address, monitor or page"
              aria-label="Search"
              onKeyDown={(e) => {
                if (e.key === "ArrowDown") setSel((s) => Math.min(found.length - 1, s + 1));
                else if (e.key === "ArrowUp") setSel((s) => Math.max(0, s - 1));
                else if (e.key === "Enter") go(found[sel]);
                else return;
                e.preventDefault();
              }}
            />
            <ul ref={list} role="listbox">
              {found.map((i, n) => (
                <li key={i.to + i.label} role="option" aria-selected={n === sel} onMouseMove={() => setSel(n)} onClick={() => go(i)}>
                  {i.icon}
                  <span className="ellipsis">{i.label}</span>
                  <span className="k">{i.hint}</span>
                </li>
              ))}
              {found.length === 0 && <li className="muted">Nothing matches “{q}”.</li>}
            </ul>
          </div>
        </div>,
        document.body,
      )}
    </>
  );
}
