import { useEffect, useState } from "react";
import { Trash2 } from "lucide-react";

/** Row selection for list screens: `ids` are the selectable rows currently shown. */
export function useBulk(ids: string[]) {
  const [sel, setSel] = useState<Set<string>>(new Set());
  // Forget rows that disappeared (deleted, filtered out).
  useEffect(() => {
    setSel((cur) => {
      const keep = new Set([...cur].filter((x) => ids.includes(x)));
      return keep.size === cur.size ? cur : keep;
    });
  }, [ids.join("|")]); // eslint-disable-line react-hooks/exhaustive-deps
  const toggle = (id: string) =>
    setSel((c) => {
      const n = new Set(c);
      n.has(id) ? n.delete(id) : n.add(id);
      return n;
    });
  const allOn = ids.length > 0 && ids.every((i) => sel.has(i));
  const toggleAll = () => setSel(allOn ? new Set() : new Set(ids));
  return { sel, toggle, toggleAll, allOn, some: sel.size > 0 && !allOn, clear: () => setSel(new Set()) };
}

export function CheckCell({ checked, onChange, label, disabled }: { checked: boolean; onChange: () => void; label: string; disabled?: boolean }) {
  return <input type="checkbox" className="bulk-check" aria-label={label} checked={checked} disabled={disabled} onChange={onChange} onClick={(e) => e.stopPropagation()} />;
}

export function HeadCheck({ b, label }: { b: ReturnType<typeof useBulk>; label: string }) {
  return (
    <th style={{ width: 36 }}>
      <input type="checkbox" className="bulk-check" aria-label={label} checked={b.allOn} ref={(el) => { if (el) el.indeterminate = b.some; }} onChange={b.toggleAll} />
    </th>
  );
}

/** Appears while rows are selected. */
export function BulkBar({ count, size, noun, onDelete, onClear }: { count: number; size?: string; noun: string; onDelete: () => void; onClear: () => void }) {
  if (count === 0) return null;
  return (
    <div className="bulk-bar">
      <b>{count} {noun}{count === 1 ? "" : "s"} selected{size ? ` · ${size}` : ""}</b>
      <span className="spacer" />
      <button className="btn sm" onClick={onClear}>Clear</button>
      <button className="btn sm filled danger" onClick={onDelete}><Trash2 size={16} /> Delete selected</button>
    </div>
  );
}
