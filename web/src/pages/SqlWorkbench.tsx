import { ReactNode, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Activity, ChevronDown, ChevronRight, Code2, Columns3, Database, Download, Eye, FunctionSquare, LogOut, Play, Plus, RefreshCw, Search, Sheet, X } from "lucide-react";
import { rpc } from "../api";
import type { Server } from "../types";
import { CodeEditor } from "../components/CodeEditor";
import { BrandIcon } from "../components/OsIcon";
import { CopyButton, Dialog, Empty, ErrorBanner, Loading, SearchBox, Seg, Sorted, Spinner, useConfirm, useLocalStorage } from "../components/ui";
import { ago, bytes, plural } from "../format";

interface Info { version: string; server_name: string; login: string; sysadmin: boolean }
interface Conn { session: string; info: Info; host: string; user: string }
interface Db {
  name: string; state: string; recovery: string; compat: number; read_only: boolean; created: string; access: boolean; system: boolean;
  data: number | null; log: number | null; log_wait: string | null; backup_full: string | null; backup_log: string | null;
}
interface Obj { schema: string; name: string; type: string; modified: string; rows: number | null; bytes: number | null }
interface Detail {
  columns: { name: string; type: string; nullable: boolean; identity: boolean; computed: string | null; default: string | null; pk: boolean }[];
  indexes: { name: string | null; type: string; unique: boolean; pk: boolean; disabled: boolean; columns: string; included: string | null }[];
  foreign_keys: { name: string; from: string; to: string; columns: string; outgoing: boolean; on_delete: string }[];
  definition: string | null;
}
interface Result {
  sets: { columns: { name: string; type: string }[]; rows: any[][]; more: boolean }[];
  affected: number | null; ms: number; database: string; open_transactions: number; cut: boolean;
}
type Tab =
  | { id: string; kind: "databases" | "activity" }
  | { id: string; kind: "object"; db: string; obj: Obj }
  | { id: string; kind: "query"; title: string; db: string; sql: string; run?: boolean };

const GROUPS: { key: string; label: string; types: string[]; icon: ReactNode }[] = [
  { key: "t", label: "Tables", types: ["U"], icon: <Sheet size={14} /> },
  { key: "v", label: "Views", types: ["V"], icon: <Eye size={14} /> },
  { key: "p", label: "Procedures", types: ["P"], icon: <Code2 size={14} /> },
  { key: "f", label: "Functions", types: ["FN", "IF", "TF"], icon: <FunctionSquare size={14} /> },
  { key: "r", label: "Triggers", types: ["TR"], icon: <Activity size={14} /> },
];
const quote = (n: string) => `[${n.replace(/]/g, "]]")}]`;
/** SQL Server dates without a zone are the server's local time: shown as they are. */
const when = (t: string | null) => (t ? t.slice(0, 16).replace("T", " ") : "—");

/** What was open survives a visit to another tab of the page (never written to disk). */
const kept = new Map<string, { tabs: Tab[]; cur: string; seq: number }>();
const KEY = (id: string) => `monitorlab.sql.${id}`;
function stored(id: string): Conn | null {
  try {
    return JSON.parse(sessionStorage.getItem(KEY(id)) ?? "null");
  } catch {
    return null;
  }
}
function store(id: string, c: Conn | null) {
  try {
    c ? sessionStorage.setItem(KEY(id), JSON.stringify(c)) : sessionStorage.removeItem(KEY(id));
  } catch {
    /* private mode: the session then ends with the page */
  }
}

export function SqlWorkbench({ s, instances }: { s: Server; instances: string[] }) {
  const [conn, setConn] = useState<Conn | null>(() => stored(s.id));
  const [note, setNote] = useState<string | null>(null);
  const set = (c: Conn | null, n: string | null = null) => {
    store(s.id, c);
    if (!c) kept.delete(s.id);
    setConn(c);
    setNote(n);
  };
  return conn
    ? <Bench key={conn.session} s={s} conn={conn} onEnd={(n) => { store(s.id, null); setConn(null); setNote(n ?? null); if (!n) kept.delete(s.id); }} />
    : <Login s={s} instances={instances} note={note} onDone={(c) => set(c)} />;
}

// ------------------------------------------------------------------ sign in

function Login({ s, instances, note, onDone }: { s: Server; instances: string[]; note: string | null; onDone: (c: Conn) => void }) {
  const [last, setLast] = useLocalStorage<{ host: string; port: string; instance: string; user: string }>(`monitorlab.sql.last.${s.id}`, { host: "", port: "", instance: instances.find((i) => i !== "MSSQLSERVER") && !instances.includes("MSSQLSERVER") ? instances[0] : "", user: "" });
  const [f, setF] = useState(last);
  const [password, setPassword] = useState("");
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const go = async (e: React.FormEvent) => {
    e.preventDefault();
    setBusy(true);
    setErr(null);
    try {
      const r = await rpc<{ session: string; info: Info }>(s.id, { op: "sql_login", host: f.host.trim(), port: f.port ? Number(f.port) : undefined, instance: f.instance.trim() || undefined, user: f.user.trim(), password });
      setLast(f);
      onDone({ ...r, host: f.host.trim() || s.name, user: f.user.trim() });
    } catch (x: any) {
      setErr(x.message);
      setBusy(false);
    }
  };
  return (
    <form className="card card-pad col" style={{ maxWidth: 520, gap: 14 }} onSubmit={go}>
      <div className="row" style={{ gap: 12 }}>
        <BrandIcon brand="sqlserver" size={30} />
        <div>
          <h3>Sign in to SQL Server</h3>
          <div className="small muted">With a SQL Server login, for example sa</div>
        </div>
      </div>
      {note && <div className="banner">{note}</div>}
      <div className="form-grid">
        <div className="field"><label htmlFor="sq-h">Server</label><input id="sq-h" className="input" value={f.host} onChange={(e) => setF({ ...f, host: e.target.value })} placeholder={`${s.name} itself`} autoComplete="off" /></div>
        <div className="field"><label htmlFor="sq-p">Port</label><input id="sq-p" className="input" inputMode="numeric" value={f.port} disabled={!!f.instance.trim()} onChange={(e) => setF({ ...f, port: e.target.value.replace(/\D/g, "").slice(0, 5) })} placeholder={f.instance.trim() ? "asked from the instance" : "1433"} /></div>
        <div className="field"><label htmlFor="sq-i">Named instance</label><input id="sq-i" className="input" value={f.instance} onChange={(e) => setF({ ...f, instance: e.target.value })} placeholder="none" autoComplete="off" /></div>
      </div>
      <div className="form-grid">
        <div className="field"><label htmlFor="sq-u">Login</label><input id="sq-u" className="input" required autoFocus={!f.user} value={f.user} onChange={(e) => setF({ ...f, user: e.target.value })} autoComplete="off" /></div>
        <div className="field"><label htmlFor="sq-w">Password</label><input id="sq-w" className="input" type="password" autoFocus={!!f.user} value={password} onChange={(e) => setPassword(e.target.value)} autoComplete="off" /></div>
      </div>
      {err && <div className="banner crit" style={{ overflowWrap: "anywhere" }}>{err}</div>}
      <div className="row">
        <span className="small muted grow">The password stays in the agent's memory only and is forgotten after 30 minutes without use.</span>
        <button className="btn filled" disabled={busy || !f.user.trim()}>{busy && <Spinner />} Sign in</button>
      </div>
    </form>
  );
}

// ------------------------------------------------------------------ workbench

function Bench({ s, conn, onEnd }: { s: Server; conn: Conn; onEnd: (note?: string) => void }) {
  const init = kept.get(s.id) ?? { tabs: [{ id: "databases", kind: "databases" } as Tab], cur: "databases", seq: 1 };
  const [tabs, setTabs] = useState<Tab[]>(init.tabs);
  const [cur, setCur] = useState(init.cur);
  const seq = useRef(init.seq);
  useEffect(() => { kept.set(s.id, { tabs, cur, seq: seq.current }); }, [s.id, tabs, cur]);
  const end = useRef(onEnd);
  end.current = onEnd;

  const call = useCallback(async <T,>(req: Record<string, unknown>): Promise<T> => {
    try {
      return await rpc<T>(s.id, { session: conn.session, ...req });
    } catch (e: any) {
      if (String(e.message).includes("sql_session_expired")) {
        end.current("The SQL session ended (30 minutes without use, or the agent restarted). Sign in again; your open queries are kept.");
        throw new Error("Session ended");
      }
      throw e;
    }
  }, [s.id, conn.session]);

  const [dbs, setDbs] = useState<{ databases: Db[]; backups_known: boolean } | null>(null);
  const [dbErr, setDbErr] = useState<string | null>(null);
  const loadDbs = useCallback(() => call<{ databases: Db[]; backups_known: boolean }>({ op: "sql_databases" }).then((r) => { setDbs(r); setDbErr(null); }, (e) => setDbErr(e.message)), [call]);
  useEffect(() => { loadDbs(); }, [loadDbs]);

  const [objs, setObjs] = useState<Record<string, { objects: Obj[]; columns: Record<string, string[]> } | string>>({});
  const asked = useRef(new Set<string>());
  const loadObjs = useCallback((db: string, again = false) => {
    if (asked.current.has(db) && !again) return;
    asked.current.add(db);
    call<{ objects: Obj[]; columns: Record<string, string[]> }>({ op: "sql_objects", database: db }).then((r) => setObjs((o) => ({ ...o, [db]: r })), (e) => { asked.current.delete(db); setObjs((o) => ({ ...o, [db]: e.message })); });
  }, [call]);

  const add = (t: Tab) => { setTabs((l) => (l.some((x) => x.id === t.id) ? l : [...l, t])); setCur(t.id); };
  const openObj = (db: string, obj: Obj) => add({ id: `o:${db}.${obj.schema}.${obj.name}`, kind: "object", db, obj });
  const newQuery = (db: string, sql = "", run = false) => { const n = seq.current++; add({ id: `q:${n}`, kind: "query", title: `Query ${n}`, db, sql, run }); };
  const close = (id: string) => setTabs((l) => {
    const i = l.findIndex((x) => x.id === id);
    const t = l[i];
    if (t.kind === "query" && t.sql.trim() && !window.confirm("Close this query? Its text is not saved.")) return l;
    const n = l.filter((x) => x.id !== id);
    if (cur === id) setCur(n[Math.max(0, i - 1)].id);
    return n;
  });
  const patch = useCallback((id: string, p: Partial<Extract<Tab, { kind: "query" }>>) => setTabs((l) => l.map((t) => (t.id === id ? ({ ...t, ...p } as Tab) : t))), []);
  const first = dbs?.databases.find((d) => !d.system && d.access)?.name ?? "master";
  const active = tabs.find((t) => t.id === cur) ?? tabs[0];
  const curDb = active.kind === "object" || active.kind === "query" ? active.db : first;

  return (
    <div className="sqlw">
      <Tree conn={conn} dbs={dbs?.databases ?? null} objs={objs} active={active} load={loadObjs} onObj={openObj} onQuery={(d) => newQuery(d)}
        onRefresh={() => { loadDbs(); [...asked.current].forEach((d) => loadObjs(d, true)); }}
        onEnd={() => { rpc(s.id, { op: "sql_logout", session: conn.session }).catch(() => {}); onEnd(); }} />
      <div style={{ minWidth: 0 }}>
        <div className="qtabs" role="tablist" style={{ marginBottom: 10 }}>
          {tabs.map((t) => (
            <span key={t.id} style={{ display: "inline-flex", position: "relative", flex: "none" }}>
              <button role="tab" aria-selected={active.id === t.id} className={active.id === t.id ? "on" : ""} style={t.kind === "databases" ? undefined : { paddingRight: 30 }} onClick={() => setCur(t.id)} onAuxClick={(e) => e.button === 1 && t.kind !== "databases" && close(t.id)}>
                {t.kind === "query" ? <><Code2 size={14} /> {t.title}</> : t.kind === "object" ? <>{GROUPS.find((g) => g.types.includes(t.obj.type))?.icon} {t.obj.name}</> : t.kind === "activity" ? <><Activity size={14} /> Activity</> : <><Database size={14} /> Databases</>}
              </button>
              {t.kind !== "databases" && <button aria-label="Close" style={{ position: "absolute", right: 4, top: 5, width: 22, height: 22, padding: 0, justifyContent: "center", background: "none" }} onClick={() => close(t.id)}><X size={13} /></button>}
            </span>
          ))}
          <button onClick={() => newQuery(curDb)} title="New query"><Plus size={15} /> Query</button>
          {!tabs.some((t) => t.kind === "activity") && <button onClick={() => add({ id: "activity", kind: "activity" })}><Activity size={14} /> Activity</button>}
        </div>
        {active.kind === "databases" && (dbErr && !dbs ? <ErrorBanner error={dbErr} onRetry={loadDbs} /> : !dbs ? <Loading /> : <Databases d={dbs} conn={conn} onQuery={(d) => newQuery(d)} />)}
        {active.kind === "activity" && <ActivityView call={call} onQuery={(sql) => newQuery(curDb, sql)} />}
        {active.kind === "object" && <ObjectView key={active.id} call={call} db={active.db} obj={active.obj} onRows={() => newQuery(active.db, `SELECT TOP (200) *\nFROM ${quote(active.obj.schema)}.${quote(active.obj.name)}`, true)} onQuery={(sql) => newQuery(active.db, sql)} />}
        {/* Query tabs stay mounted, so results are still there after looking at a table. */}
        {tabs.map((t) => t.kind === "query" && (
          <div key={t.id} style={{ display: t.id === active.id ? undefined : "none" }}>
            <QueryView call={call} t={t} dbs={dbs?.databases ?? []} schema={typeof objs[t.db] === "object" ? (objs[t.db] as any).columns : undefined} load={loadObjs} patch={patch} />
          </div>
        ))}
      </div>
    </div>
  );
}

function Tree({ conn, dbs, objs, active, load, onObj, onQuery, onRefresh, onEnd }: {
  conn: Conn; dbs: Db[] | null; objs: Record<string, { objects: Obj[] } | string>; active: Tab; load: (db: string) => void; onObj: (db: string, o: Obj) => void; onQuery: (db: string) => void; onRefresh: () => void; onEnd: () => void;
}) {
  const [open, setOpen] = useState<Set<string>>(new Set());
  const [q, setQ] = useState("");
  const [sys, setSys] = useState(false);
  const flip = (k: string) => setOpen((o) => { const n = new Set(o); n.has(k) ? n.delete(k) : n.add(k); return n; });
  const n = q.trim().toLowerCase();
  const list = (dbs ?? []).filter((d) => sys || !d.system);
  // With one database there is nothing to choose: show it opened.
  useEffect(() => {
    const u = (dbs ?? []).filter((d) => !d.system && d.access);
    if (u.length === 1) { setOpen((o) => new Set([...o, u[0].name, `${u[0].name}/t`])); load(u[0].name); }
  }, [dbs, load]);
  const Arrow = ({ on }: { on: boolean }) => (on ? <ChevronDown size={14} /> : <ChevronRight size={14} />);
  return (
    <div className="tree">
      <div className="row" style={{ padding: "10px 8px 8px 12px", gap: 8 }}>
        <BrandIcon brand="sqlserver" size={18} />
        <div className="grow" style={{ minWidth: 0 }}>
          <div className="ellipsis" style={{ fontWeight: 600, fontSize: 13.5 }} title={conn.info.server_name}>{conn.info.server_name || conn.host}</div>
          <div className="small faint ellipsis">{conn.info.login}</div>
        </div>
        <button className="icon-btn sm" title="Read the lists again" aria-label="Refresh" onClick={onRefresh}><RefreshCw size={15} /></button>
        <button className="icon-btn sm" title="Sign out" aria-label="Sign out" onClick={onEnd}><LogOut size={15} /></button>
      </div>
      <div style={{ padding: "0 8px 6px" }}><SearchBox value={q} onChange={setQ} placeholder="Find a table or procedure" /></div>
      <div className="scroll">
        {!dbs && <Loading />}
        {list.map((d) => {
          const on = open.has(d.name);
          const o = objs[d.name];
          return (
            <div key={d.name}>
              <div style={{ position: "relative" }}>
                <button className="nd" style={{ fontWeight: 550, opacity: d.access ? 1 : 0.55 }} title={d.access ? undefined : `This login has no access (${d.state.toLowerCase()})`} disabled={!d.access} onClick={() => { flip(d.name); load(d.name); }}><Arrow on={on} /><Database size={14} /> <span className="ellipsis">{d.name}</span></button>
                {d.access && on && <button className="icon-btn sm" style={{ position: "absolute", right: 0, top: -1 }} title={`New query in ${d.name}`} aria-label={`New query in ${d.name}`} onClick={() => onQuery(d.name)}><Plus size={14} /></button>}
              </div>
              {on && (o == null ? <div className="small muted" style={{ padding: "3px 30px" }}>Loading…</div> : typeof o === "string" ? <div className="small" style={{ padding: "3px 10px 3px 30px", color: "var(--crit-text)", whiteSpace: "normal" }}>{o}</div> : GROUPS.map((g) => {
                const l = o.objects.filter((x) => g.types.includes(x.type) && (!n || `${x.schema}.${x.name}`.toLowerCase().includes(n)));
                if (!l.length) return null;
                const k = `${d.name}/${g.key}`;
                const gon = n ? true : open.has(k);
                return (
                  <div key={g.key}>
                    <button className="nd" style={{ paddingLeft: 20 }} onClick={() => flip(k)}><Arrow on={gon} />{g.label}<span className="cnt">{l.length}</span></button>
                    {gon && l.slice(0, 500).map((x) => (
                      <button key={`${x.schema}.${x.name}`} className={`nd ${active.kind === "object" && active.db === d.name && active.obj.name === x.name && active.obj.schema === x.schema ? "on" : ""}`} style={{ paddingLeft: 40 }} title={`${x.schema}.${x.name}`} onClick={() => onObj(d.name, x)}>
                        {g.icon}<span className="ellipsis">{x.schema !== "dbo" && <span className="faint">{x.schema}.</span>}{x.name}</span>
                        {x.rows != null && g.key === "t" && <span className="cnt" title="Rows">{x.rows.toLocaleString()}</span>}
                      </button>
                    ))}
                    {gon && l.length > 500 && <div className="small muted" style={{ paddingLeft: 40 }}>and {l.length - 500} more; use the search</div>}
                  </div>
                );
              }))}
              {on && o != null && typeof o !== "string" && !o.objects.length && <div className="small muted" style={{ padding: "3px 30px" }}>Empty, or nothing this login may see</div>}
            </div>
          );
        })}
        {n && !list.some((d) => typeof objs[d.name] === "object") && <div className="small muted" style={{ padding: 8, whiteSpace: "normal" }}>Open a database first; the search looks in open databases.</div>}
        {dbs?.some((d) => d.system) && <label className="check small muted" style={{ padding: "8px 6px" }}><input type="checkbox" checked={sys} onChange={(e) => setSys(e.target.checked)} /> Show system databases</label>}
      </div>
    </div>
  );
}

// ------------------------------------------------------------------ databases

function Databases({ d, conn, onQuery }: { d: { databases: Db[]; backups_known: boolean }; conn: Conn; onQuery: (db: string) => void }) {
  const LOG_WAIT: Record<string, string> = { LOG_BACKUP: "waits for a log backup", ACTIVE_TRANSACTION: "held by an open transaction", ACTIVE_BACKUP_OR_RESTORE: "held by a running backup" };
  const ver = conn.info.version.split("\n")[0].trim();
  const age = (t: string | null) => (t ? (Date.now() - Date.parse(t)) / 86400000 : Infinity);
  return (
    <div className="col" style={{ gap: 10 }}>
      <div className="small muted">{ver}. Signed in as <b style={{ color: "var(--text)" }}>{conn.info.login}</b>{conn.info.sysadmin ? ", a system administrator" : ""}.</div>
      <div className="card table-wrap">
        <Sorted rows={d.databases} acc={{ name: (x) => x.name, state: (x) => x.state, data: (x) => x.data, log: (x) => x.log, rec: (x) => x.recovery, full: (x) => x.backup_full, compat: (x) => x.compat }}>{(S) => (
          <table className="table">
            <thead><tr>{S.th("name", "Database")}{S.th("state", "State")}{S.th("data", "Data", "num")}{S.th("log", "Log", "num")}{S.th("rec", "Recovery")}{S.th("full", "Last full backup")}<th>Last log backup</th>{S.th("compat", "Level", "num")}<th /></tr></thead>
            <tbody>
              {S.rows.map((x) => (
                <tr key={x.name}>
                  <td><div style={{ fontWeight: 550 }}>{x.name}</div><div className="small faint">{x.system ? "system" : `created ${when(x.created).slice(0, 10)}`}{x.read_only ? ", read-only" : ""}</div></td>
                  <td><span className={`chip ${x.state === "ONLINE" ? "good" : x.state === "OFFLINE" ? "" : "crit"}`}>{x.state.toLowerCase().replace(/_/g, " ")}</span></td>
                  <td className="num tnum small">{x.data != null ? bytes(x.data) : "—"}</td>
                  <td className="num tnum small">{x.log != null ? bytes(x.log) : "—"}{x.log != null && x.data != null && x.log > x.data && x.log > 1073741824 && <div style={{ color: "var(--warn-text)" }}>{LOG_WAIT[x.log_wait ?? ""] ?? "larger than the data"}</div>}</td>
                  <td className="small">{x.recovery.toLowerCase().replace(/_/g, " ")}</td>
                  <td className="small nowrap">{!d.backups_known ? <span className="faint" title="This login may not read the backup history (msdb)">not visible</span> : x.name === "tempdb" ? <span className="faint">not needed</span> : x.backup_full ? <span style={{ color: !x.system && age(x.backup_full) > 7 ? "var(--warn-text)" : undefined }}>{when(x.backup_full)}</span> : <span style={{ color: x.system ? "var(--text-3)" : "var(--warn-text)", fontWeight: x.system ? 400 : 600 }}>never</span>}</td>
                  <td className="small nowrap">{!d.backups_known ? "" : x.recovery === "SIMPLE" ? <span className="faint">not needed</span> : x.backup_log ? when(x.backup_log) : x.name === "tempdb" ? "" : <span style={{ color: x.system ? "var(--text-3)" : "var(--warn-text)" }}>never</span>}</td>
                  <td className="num tnum small">{x.compat}</td>
                  <td className="actions">{x.access && <button className="btn sm" onClick={() => onQuery(x.name)}>Query</button>}</td>
                </tr>
              ))}
            </tbody>
          </table>
        )}</Sorted>
      </div>
    </div>
  );
}

// ------------------------------------------------------------------ one table, view, procedure

type Call = <T>(req: Record<string, unknown>) => Promise<T>;

function ObjectView({ call, db, obj, onRows, onQuery }: { call: Call; db: string; obj: Obj; onRows: () => void; onQuery: (sql: string) => void }) {
  const [d, setD] = useState<Detail | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const load = useCallback(() => { setErr(null); call<Detail>({ op: "sql_object", database: db, schema: obj.schema, name: obj.name }).then(setD, (e) => setErr(e.message)); }, [call, db, obj]);
  useEffect(load, [load]);
  const code = !["U", "V"].includes(obj.type);
  const tabs = [...(code ? [] : [["columns", "Columns"]]), ...(obj.type === "U" ? [["indexes", "Indexes"], ["keys", "Relations"]] : []), ...(obj.type !== "U" ? [["def", "Definition"]] : [])] as [string, string][];
  const [tab, setTab] = useState(tabs[0][0]);
  const full = `${quote(obj.schema)}.${quote(obj.name)}`;
  return (
    <div className="card">
      <div className="card-head row wrap" style={{ gap: 10 }}>
        <div className="grow" style={{ minWidth: 200 }}>
          <h3 style={{ overflowWrap: "anywhere" }}>{obj.schema}.{obj.name}</h3>
          <div className="small muted">in {db}{obj.rows != null ? `, ${obj.rows.toLocaleString()} rows` : ""}{obj.bytes != null ? `, ${bytes(obj.bytes)}` : ""}, structure changed {when(obj.modified)}</div>
        </div>
        {!code && <button className="btn sm outlined" onClick={onRows}><Sheet size={15} /> Show rows</button>}
        {!code && d && <button className="btn sm" onClick={() => onQuery(`SELECT ${d.columns.map((c) => quote(c.name)).join(",\n       ")}\nFROM ${full}\nWHERE `)}>New SELECT</button>}
        <CopyButton text={full} label="Copy name" />
      </div>
      <div className="subtabs" style={{ margin: "4px 12px 10px" }}>{tabs.map(([k, l]) => <button key={k} className={tab === k ? "on" : ""} onClick={() => setTab(k)}>{l}{d && k === "columns" ? ` ${d.columns.length}` : d && k === "indexes" ? ` ${d.indexes.length}` : d && k === "keys" ? ` ${d.foreign_keys.length}` : ""}</button>)}</div>
      {err && <div style={{ padding: 14 }}><ErrorBanner error={err} onRetry={load} /></div>}
      {!d && !err && <Loading />}
      {d && tab === "columns" && (
        <div className="table-wrap"><table className="table">
          <thead><tr><th>Column</th><th>Type</th><th>Empty allowed</th><th>Default</th></tr></thead>
          <tbody>{d.columns.map((c) => (
            <tr key={c.name}><td style={{ fontWeight: c.pk ? 650 : 500 }}>{c.name}{c.pk && <span className="chip info" style={{ marginLeft: 8 }}>primary key</span>}{c.identity && <span className="small faint" style={{ marginLeft: 8 }}>counts up by itself</span>}</td><td className="mono small">{c.type}</td><td className="small">{c.nullable ? "yes" : "no"}</td><td className="mono small" style={{ overflowWrap: "anywhere" }}>{c.computed ? <>computed: {c.computed}</> : c.default ?? ""}</td></tr>
          ))}</tbody>
        </table></div>
      )}
      {d && tab === "indexes" && (
        <div className="table-wrap">{d.indexes.length === 0 ? <Empty icon={<Search size={22} />} title="No index">Every lookup reads the whole table.</Empty> : <table className="table">
          <thead><tr><th>Index</th><th>Type</th><th>Columns</th><th>Included</th></tr></thead>
          <tbody>{d.indexes.map((i, k) => (
            <tr key={k}><td style={{ fontWeight: 550, overflowWrap: "anywhere" }}>{i.name ?? "(heap)"}{i.disabled && <span className="chip warn" style={{ marginLeft: 8 }}>disabled</span>}</td><td className="small">{[i.pk ? "primary key" : i.unique ? "unique" : "", i.type.toLowerCase()].filter(Boolean).join(", ")}</td><td className="mono small">{i.columns}</td><td className="mono small">{i.included ?? ""}</td></tr>
          ))}</tbody>
        </table>}</div>
      )}
      {d && tab === "keys" && (
        <div className="table-wrap">{d.foreign_keys.length === 0 ? <Empty icon={<Columns3 size={22} />} title="No foreign keys" /> : <table className="table">
          <thead><tr><th>Relation</th><th>From</th><th>To</th><th>Columns</th><th>On delete</th></tr></thead>
          <tbody>{d.foreign_keys.map((k, i) => <tr key={i}><td className="small" style={{ overflowWrap: "anywhere" }}>{k.name}</td><td style={{ fontWeight: k.outgoing ? 400 : 550 }}>{k.from}</td><td style={{ fontWeight: k.outgoing ? 550 : 400 }}>{k.to}</td><td className="mono small">{k.columns}</td><td className="small">{k.on_delete.toLowerCase().replace(/_/g, " ")}</td></tr>)}</tbody>
        </table>}</div>
      )}
      {d && tab === "def" && <div style={{ padding: 14 }}>{d.definition ? <><CodeEditor lang="sql" readOnly value={d.definition} height="calc(100vh - 420px)" label="Definition" /><button className="btn sm" style={{ marginTop: 8 }} onClick={() => onQuery(d.definition!.replace(/\bCREATE\s+(OR\s+ALTER\s+)?(?=(VIEW|PROC|PROCEDURE|FUNCTION|TRIGGER)\b)/i, "ALTER "))}>Edit in a query</button></> : <div className="small muted">The definition is encrypted, or this login may not read it.</div>}</div>}
    </div>
  );
}

// ------------------------------------------------------------------ query

/** Statements worth a second look before they run. */
export function risky(sql: string): string | null {
  const t = sql.replace(/--.*$/gm, " ").replace(/\/\*[\s\S]*?\*\//g, " ").replace(/N?'(?:[^']|'')*'/g, "''");
  const m = t.match(/\b(DROP|TRUNCATE)\s+(TABLE|DATABASE|VIEW|SCHEMA|PROC|PROCEDURE|INDEX|COLUMN|LOGIN|USER)\b/i);
  if (m) return `This contains ${m[0].toUpperCase().replace(/\s+/g, " ")}.`;
  // One statement reaches until the next one starts.
  for (const p of t.split(/;|^\s*GO\s*$|(?=\b(?:UPDATE|DELETE|INSERT|SELECT|MERGE|EXEC|CREATE|ALTER)\b)/im)) {
    const k = p?.match(/^\s*(UPDATE|DELETE)\b/i);
    // UPDATE is also a word in "CREATE TRIGGER … AFTER UPDATE AS" and "UPDATE STATISTICS": only with SET it changes rows.
    if (k && (k[1].toUpperCase() === "DELETE" ? !/^\s*DELETE\s*(,|AS\b)/i.test(p) : /\bSET\b/i.test(p))) {
      // "UPDATE … SET x = (SELECT …) WHERE": the WHERE is in a later piece; look at all that follows until a semicolon.
      const rest = t.slice(t.indexOf(p)).split(";")[0];
      if (!/\bWHERE\b|\bJOIN\b/i.test(rest)) return `${k[1].toUpperCase()} without WHERE changes every row of the table.`;
    }
  }
  return null;
}

const csvCell = (v: any) => { const s = v == null ? "" : String(v); return /[",\r\n]/.test(s) ? `"${s.replace(/"/g, '""')}"` : s; };

function QueryView({ call, t, dbs, schema, load, patch }: { call: Call; t: Extract<Tab, { kind: "query" }>; dbs: Db[]; schema?: Record<string, string[]>; load: (db: string) => void; patch: (id: string, p: Partial<Extract<Tab, { kind: "query" }>>) => void }) {
  const confirm = useConfirm();
  const [write, setWrite] = useState(false);
  const [max, setMax] = useState("500");
  const [res, setRes] = useState<Result | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const [busy, setBusy] = useState<number | null>(null);
  const [, tick] = useState(0);
  useEffect(() => load(t.db), [t.db, load]);
  useEffect(() => { if (busy == null) return; const i = setInterval(() => tick((x) => x + 1), 500); return () => clearInterval(i); }, [busy]);
  const box = useRef<HTMLDivElement>(null);
  const exec = async (sql: string) => {
    setBusy(Date.now());
    setErr(null);
    try {
      const r = await call<Result>({ op: "sql_query", database: t.db, sql, read_only: !write, max_rows: Number(max), timeout_secs: 300 });
      setRes(r);
      if (r.database !== t.db) patch(t.id, { db: r.database });
    } catch (e: any) {
      setErr(e.message);
      setRes(null);
    } finally {
      setBusy(null);
    }
  };
  const run = (sql: string) => {
    if (!sql.trim() || busy != null) return;
    const why = write ? risky(sql) : null;
    if (!why) return void exec(sql);
    confirm({ title: "Run this?", body: <>{why} It runs on <b>{t.db}</b> and cannot be undone.</>, confirm: "Run", danger: true, action: async () => { void exec(sql); } });
  };
  const auto = useRef(t.run);
  useEffect(() => { if (auto.current) { auto.current = false; patch(t.id, { run: false }); void exec(t.sql); } }, []); // eslint-disable-line react-hooks/exhaustive-deps
  return (
    <div className="col" style={{ gap: 10 }}>
      <div className="row wrap" style={{ gap: 10 }}>
        <button className="btn sm filled" style={{ height: 34 }} disabled={busy != null || !t.sql.trim()} title="Ctrl+Enter. Runs the selected text, or everything."
          onClick={async () => { const m = await import("../components/CodeEditorImpl"); run(m.selectionOf(box.current) ?? t.sql); }}>
          {busy != null ? <Spinner /> : <Play size={15} />} {busy != null ? `Running, ${Math.round((Date.now() - busy) / 1000)} s` : "Run"}
        </button>
        <select className="select" style={{ width: "auto", minWidth: 170, height: 34 }} value={t.db} onChange={(e) => patch(t.id, { db: e.target.value })} aria-label="Database">{dbs.filter((d) => d.access || d.name === t.db).map((d) => <option key={d.name}>{d.name}</option>)}</select>
        <Seg value={write ? "w" : "r"} onChange={(v) => setWrite(v === "w")} options={[{ value: "r", label: "Read only" }, { value: "w", label: "Allow changes" }]} />
        <label className="row small muted" style={{ gap: 6 }}>Rows <select className="select" style={{ width: "auto", height: 34 }} value={max} onChange={(e) => setMax(e.target.value)}>{["100", "500", "2000", "10000"].map((x) => <option key={x}>{x}</option>)}</select></label>
        <span className="small faint">{write ? "Changes are saved at once" : "Whatever runs is rolled back"}</span>
      </div>
      <div ref={box}><CodeEditor lang="sql" value={t.sql} onChange={(v) => patch(t.id, { sql: v })} onRun={run} schema={schema} height="240px" /></div>
      {err && <div className="banner crit" style={{ whiteSpace: "pre-wrap", overflowWrap: "anywhere" }}>{err}</div>}
      {res && (
        <>
          {res.open_transactions > 0 && <div className="banner warn">A transaction is still open. Its changes are not saved and it can block others: run COMMIT or ROLLBACK.</div>}
          {res.sets.length === 0 && <div className="small muted">Done in {res.ms} ms{res.affected != null && res.affected > 0 ? `, ${plural(res.affected, "row")} changed` : ""}.</div>}
          {res.sets.map((x, i) => <Grid key={i} set={x} name={`${t.db}-${t.title.toLowerCase().replace(" ", "-")}${res.sets.length > 1 ? `-${i + 1}` : ""}`} head={`${x.rows.length.toLocaleString()}${x.more ? " rows shown, there are more" : x.rows.length === 1 ? " row" : " rows"}${i === 0 ? `, ${res.ms} ms` : ""}`} />)}
          {res.cut && <div className="small muted">Reading was stopped far beyond the row limit. Add TOP or WHERE to see other rows.</div>}
        </>
      )}
    </div>
  );
}

const PAGE = 300;

function Grid({ set, name, head }: { set: Result["sets"][number]; name: string; head: string }) {
  const [sort, setSort] = useState<{ c: number; d: 1 | -1 } | null>(null);
  const [n, setN] = useState(PAGE);
  const [cell, setCell] = useState<{ col: string; v: any } | null>(null);
  const num = useMemo(() => set.columns.map((_, i) => { const v = set.rows.find((r) => r[i] != null)?.[i]; return typeof v === "number" || (typeof v === "string" && /^(int|numeric|decimal|money|float)/.test(set.columns[i].type) && /^-?[\d.]+$/.test(v)); }), [set]);
  const rows = useMemo(() => {
    if (!sort) return set.rows;
    const { c, d } = sort;
    return [...set.rows].sort((a, b) => (a[c] == null ? 1 : 0) - (b[c] == null ? 1 : 0) || d * (num[c] ? Number(a[c]) - Number(b[c]) : String(a[c]).localeCompare(String(b[c]))));
  }, [set, sort, num]);
  const save = () => {
    const csv = "\uFEFF" + [set.columns.map((c) => csvCell(c.name)).join(","), ...rows.map((r) => r.map(csvCell).join(","))].join("\r\n");
    const a = document.createElement("a");
    a.href = URL.createObjectURL(new Blob([csv], { type: "text/csv" }));
    a.download = `${name}.csv`;
    a.click();
    setTimeout(() => URL.revokeObjectURL(a.href), 1000);
  };
  return (
    <div>
      <div className="row small muted" style={{ marginBottom: 6 }}><span className="grow">{head}</span>{set.rows.length > 0 && <button className="btn sm" onClick={save}><Download size={14} /> CSV</button>}</div>
      <div className="res-grid" onScroll={(e) => { const x = e.currentTarget; if (n < rows.length && x.scrollTop + x.clientHeight > x.scrollHeight - 400) setN(n + PAGE); }}>
        <table>
          <thead><tr><th>#</th>{set.columns.map((c, i) => <th key={i} title={c.type} aria-sort={sort?.c === i ? (sort.d === 1 ? "ascending" : "descending") : "none"} onClick={() => setSort(sort?.c !== i ? { c: i, d: 1 } : sort.d === 1 ? { c: i, d: -1 } : null)}>{c.name || "(no name)"}{sort?.c === i ? (sort.d === 1 ? " ↑" : " ↓") : ""}</th>)}</tr></thead>
          <tbody>
            {rows.slice(0, n).map((r, i) => (
              <tr key={i}><td>{i + 1}</td>{r.map((v, j) => <td key={j} className={v == null ? "null" : num[j] ? "n" : ""} onDoubleClick={() => v != null && setCell({ col: set.columns[j].name, v })}>{v == null ? "NULL" : String(v).slice(0, 300)}</td>)}</tr>
            ))}
          </tbody>
        </table>
      </div>
      {set.rows.length > 0 && <div className="small faint" style={{ marginTop: 5 }}>Double-click a cell to see all of it.</div>}
      {cell && <Dialog wide title={cell.col || "Value"} onClose={() => setCell(null)} footer={<><CopyButton text={String(cell.v)} label="Copy" /><button className="btn filled" onClick={() => setCell(null)}>Close</button></>}><pre className="code-block" style={{ margin: 0, maxHeight: "60vh", overflow: "auto", whiteSpace: "pre-wrap", overflowWrap: "anywhere" }}>{String(cell.v)}</pre></Dialog>}
    </div>
  );
}

// ------------------------------------------------------------------ activity

interface Act {
  running: { id: number; blocked_by: number | null; status: string; command: string; elapsed_ms: number; cpu_ms: number; reads: number; wait: string | null; database: string; login: string; host: string; program: string; sql: string | null }[];
  top: { count: number; cpu_ms: number; elapsed_ms: number; reads: number; last: string; database: string | null; sql: string }[];
}
const ms = (v: number) => (v >= 60_000 ? `${(v / 60_000).toFixed(1)} min` : v >= 1000 ? `${(v / 1000).toFixed(1)} s` : `${Math.round(v)} ms`);

function ActivityView({ call, onQuery }: { call: Call; onQuery: (sql: string) => void }) {
  const [d, setD] = useState<Act | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const [at, setAt] = useState(0);
  const load = useCallback(() => call<Act>({ op: "sql_activity" }).then((r) => { setD(r); setErr(null); setAt(Date.now()); }, (e) => setErr(e.message)), [call]);
  useEffect(() => { load(); const i = setInterval(() => !document.hidden && load(), 5000); return () => clearInterval(i); }, [load]);
  if (err && !d) return <ErrorBanner error={err} onRetry={load} />;
  if (!d) return <Loading />;
  const blocked = d.running.filter((r) => r.blocked_by);
  const Sql = ({ t }: { t: string | null }) => <button className="lnk mono" style={{ color: "var(--text)", fontWeight: 400, fontSize: 12, textAlign: "left", display: "-webkit-box", WebkitLineClamp: 2, WebkitBoxOrient: "vertical", overflow: "hidden", overflowWrap: "anywhere" } as React.CSSProperties} title="Open in a query" onClick={() => t && onQuery(t)}>{t ?? "—"}</button>;
  return (
    <div className="col" style={{ gap: 14 }}>
      {blocked.length > 0 && <div className="banner crit">{plural(blocked.length, "request")} blocked by another session ({[...new Set(blocked.map((b) => b.blocked_by))].join(", ")}).</div>}
      <div className="card table-wrap">
        <div className="card-head row"><h3 className="grow">Running now</h3><span className="small faint">{ago(at)}, refreshes by itself</span></div>
        {d.running.length === 0 ? <div className="small muted" style={{ padding: "4px 16px 16px" }}>Nothing is running at this moment.</div> : <table className="table">
          <thead><tr><th className="num">Session</th><th>Statement</th><th>Database</th><th>From</th><th className="num">Running for</th><th className="num">CPU</th><th>Waits for</th></tr></thead>
          <tbody>{d.running.map((r) => <tr key={r.id}><td className="num tnum">{r.id}{r.blocked_by ? <div className="chip crit">blocked by {r.blocked_by}</div> : null}</td><td style={{ minWidth: 220 }}><Sql t={r.sql} /></td><td className="small">{r.database}</td><td className="small">{r.login}<div className="faint">{[r.host, r.program].filter(Boolean).join(", ")}</div></td><td className="num tnum small">{ms(r.elapsed_ms)}</td><td className="num tnum small">{ms(r.cpu_ms)}</td><td className="small mono">{r.wait ?? ""}</td></tr>)}</tbody>
        </table>}
      </div>
      <div className="card table-wrap">
        <div className="card-head"><h3>Queries that used the most CPU</h3><div className="small muted">Since each was last compiled, all users together</div></div>
        <Sorted rows={d.top} acc={{ sql: (r) => r.sql, count: (r) => r.count, cpu: (r) => r.cpu_ms, avg: (r) => r.elapsed_ms / Math.max(1, r.count), reads: (r) => r.reads, last: (r) => r.last }}>{(S) => (
          <table className="table">
            <thead><tr>{S.th("sql", "Statement")}{S.th("count", "Runs", "num")}{S.th("cpu", "Total CPU", "num")}{S.th("avg", "Average time", "num")}{S.th("reads", "Pages read", "num")}{S.th("last", "Last run")}</tr></thead>
            <tbody>{S.rows.map((r, i) => <tr key={i}><td style={{ minWidth: 260 }}><Sql t={r.sql} />{r.database && <div className="small faint">{r.database}</div>}</td><td className="num tnum small">{r.count.toLocaleString()}</td><td className="num tnum small">{ms(r.cpu_ms)}</td><td className="num tnum small">{ms(r.elapsed_ms / Math.max(1, r.count))}</td><td className="num tnum small">{r.reads.toLocaleString()}</td><td className="small nowrap">{when(r.last)}</td></tr>)}</tbody>
          </table>
        )}</Sorted>
      </div>
    </div>
  );
}
