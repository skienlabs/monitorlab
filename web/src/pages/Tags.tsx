import { useEffect, useState } from "react";
import { Pencil, Plus, Tag as TagIcon, Trash2 } from "lucide-react";
import { api } from "../api";
import { Dialog, Spinner, useConfirm, useToast } from "../components/ui";
import { TAG_COLORS, TAG_ICONS, TagChip, TagGlyph } from "../components/Tag";
import { useServers } from "../servers";
import type { Server, Tag } from "../types";

/** Create or edit a tag: name, colour, icon and the servers that carry it. */
function TagDialog({ tag, servers, preselect, onClose, onSaved }: { tag: Tag | null; servers: Server[]; preselect?: string; onClose: () => void; onSaved: () => void }) {
  const toast = useToast();
  const [name, setName] = useState(tag?.name ?? "");
  const [color, setColor] = useState(tag?.color ?? TAG_COLORS[0]);
  const [icon, setIcon] = useState(tag?.icon ?? "tag");
  const [sel, setSel] = useState<string[]>(tag?.servers ?? (preselect ? [preselect] : []));
  const [busy, setBusy] = useState(false);
  const [monitors, setMonitors] = useState<{ id: number; name: string }[]>([]);
  const [msel, setMsel] = useState<number[]>(tag?.monitors ?? []);
  useEffect(() => {
    api<{ id: number; name: string }[]>("/monitors").then(setMonitors).catch(() => {});
  }, []);
  const save = async () => {
    setBusy(true);
    try {
      const body = { name, color, icon, servers: sel, monitors: msel };
      if (tag) await api(`/tags/${tag.id}`, { method: "PATCH", body });
      else await api("/tags", { method: "POST", body });
      toast(tag ? "Tag saved" : `Tag ${name} created`);
      onSaved();
      onClose();
    } catch (e: any) {
      toast(e.message, true);
    } finally {
      setBusy(false);
    }
  };
  const preview: Tag = { id: 0, name: name || "Tag name", color, icon, servers: [] };
  return (
    <Dialog
      wide
      title={tag ? `Edit tag ${tag.name}` : "New tag"}
      icon={<TagIcon size={20} />}
      onClose={onClose}
      footer={
        <>
          <button className="btn" onClick={onClose}>Cancel</button>
          <button className="btn filled" disabled={busy || !name.trim()} onClick={save}>{busy && <Spinner />} {tag ? "Save" : "Create tag"}</button>
        </>
      }
    >
      <div className="field">
        <label>Name</label>
        <input className="input" autoFocus maxLength={32} placeholder="e.g. Production, Softop, Test lab" value={name} onChange={(e) => setName(e.target.value)} />
      </div>
      <div className="field">
        <label>Colour</label>
        <div className="row wrap" style={{ gap: 8 }}>
          {TAG_COLORS.map((c) => (
            <button key={c} type="button" aria-label={c} onClick={() => setColor(c)} style={{ width: 28, height: 28, borderRadius: 99, background: c, border: c === color ? "3px solid var(--text)" : "3px solid transparent", cursor: "pointer" }} />
          ))}
        </div>
      </div>
      <div className="field">
        <label>Icon</label>
        <div className="row wrap" style={{ gap: 6 }}>
          {Object.keys(TAG_ICONS).map((k) => (
            <button key={k} type="button" className={`icon-btn ${k === icon ? "on" : ""}`} aria-label={k} onClick={() => setIcon(k)} style={k === icon ? { background: color, color: "#fff" } : undefined}>
              <TagGlyph tag={{ icon: k }} size={18} />
            </button>
          ))}
        </div>
      </div>
      <div className="field">
        <label>Servers with this tag <span className="muted small">({sel.length} selected)</span></label>
        <div className="card" style={{ padding: "10px 14px", maxHeight: 220, overflowY: "auto", display: "flex", flexDirection: "column", gap: 8 }}>
          {servers.map((s) => (
            <label key={s.id} className="check">
              <input type="checkbox" checked={sel.includes(s.id)} onChange={(e) => setSel((v) => (e.target.checked ? [...v, s.id] : v.filter((x) => x !== s.id)))} />
              {s.name}
            </label>
          ))}
        </div>
      </div>
      {monitors.length > 0 && (
        <div className="field">
          <label>Uptime monitors with this tag <span className="muted small">({msel.length} selected)</span></label>
          <div className="card" style={{ padding: "10px 14px", maxHeight: 180, overflowY: "auto", display: "flex", flexDirection: "column", gap: 8 }}>
            {monitors.map((m) => (
              <label key={m.id} className="check">
                <input type="checkbox" checked={msel.includes(m.id)} onChange={(e) => setMsel((v) => (e.target.checked ? [...v, m.id] : v.filter((x) => x !== m.id)))} />
                {m.name}
              </label>
            ))}
          </div>
        </div>
      )}
      <div className="small muted" style={{ display: "flex", gap: 8, alignItems: "center" }}>Preview: <TagChip tag={preview} /></div>
    </Dialog>
  );
}

/** Tag management card on Servers & agents. */
export function TagManager({ servers }: { servers: Server[] }) {
  const { tags, reloadTags, reload } = useServers();
  const [edit, setEdit] = useState<Tag | "new" | null>(null);
  const toast = useToast();
  const confirm = useConfirm();
  const done = () => {
    reloadTags();
    reload();
  };
  const remove = (t: Tag) =>
    confirm({
      title: `Delete the tag ${t.name}?`,
      body: "The servers keep running and stay in the list; they just lose this tag.",
      confirm: "Delete tag",
      danger: true,
      action: () => api(`/tags/${t.id}`, { method: "DELETE" }).then(done).catch((e) => toast(e.message, true)),
    });
  return (
    <div className="card card-pad" style={{ marginBottom: 16 }}>
      <div className="row wrap" style={{ gap: 12 }}>
        <TagIcon size={20} />
        <div className="grow">
          <b>Tags</b>
          <div className="small muted">Group servers by customer, environment or purpose. The overview groups and filters by tag, and tags make it quick to give a user access to a set of servers.</div>
        </div>
        <button className="btn tonal" onClick={() => setEdit("new")}><Plus size={17} /> New tag</button>
      </div>
      {tags.length > 0 && (
        <div className="row wrap" style={{ gap: 10, marginTop: 14 }}>
          {tags.map((t) => (
            <span key={t.id} className="row" style={{ gap: 2 }}>
              <TagChip tag={t} count={t.servers.length} />
              <button className="icon-btn sm" aria-label={`Edit ${t.name}`} onClick={() => setEdit(t)}><Pencil size={15} /></button>
              <button className="icon-btn sm danger" aria-label={`Delete ${t.name}`} onClick={() => remove(t)}><Trash2 size={15} /></button>
            </span>
          ))}
        </div>
      )}
      {edit && <TagDialog tag={edit === "new" ? null : edit} servers={servers} onClose={() => setEdit(null)} onSaved={done} />}
    </div>
  );
}

/** Quick editor for the tags of one server (row menu). */
export function ServerTagsDialog({ server, onClose }: { server: Server; onClose: () => void }) {
  const { tags, reloadTags, reload } = useServers();
  const toast = useToast();
  const [sel, setSel] = useState<number[]>(server.tags ?? []);
  const [busy, setBusy] = useState(false);
  const save = async () => {
    setBusy(true);
    try {
      await api(`/servers/${server.id}/tags`, { method: "PUT", body: { tags: sel } });
      reloadTags();
      reload();
      onClose();
    } catch (e: any) {
      toast(e.message, true);
    } finally {
      setBusy(false);
    }
  };
  return (
    <Dialog
      title={`Tags for ${server.name}`}
      icon={<TagIcon size={20} />}
      onClose={onClose}
      footer={
        <>
          <button className="btn" onClick={onClose}>Cancel</button>
          <button className="btn filled" disabled={busy} onClick={save}>{busy && <Spinner />} Save</button>
        </>
      }
    >
      {tags.length === 0 ? (
        <div className="small muted">No tags yet. Create one with “New tag” on this page first.</div>
      ) : (
        <div className="row wrap" style={{ gap: 10 }}>
          {tags.map((t) => (
            <TagChip key={t.id} tag={t} active={sel.includes(t.id)} onClick={() => setSel((v) => (v.includes(t.id) ? v.filter((x) => x !== t.id) : [...v, t.id]))} />
          ))}
        </div>
      )}
    </Dialog>
  );
}
