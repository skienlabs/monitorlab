import { Box, Building2, Cloud, Cpu, Database, FlaskConical, Globe, House, Laptop, Rocket, Server, ShieldCheck, Star, Tag as TagIcon, Users, Wrench } from "lucide-react";
import type { ReactNode } from "react";
import type { Tag } from "../types";

export const TAG_ICONS: Record<string, (size: number) => ReactNode> = {
  tag: (s) => <TagIcon size={s} />,
  server: (s) => <Server size={s} />,
  cloud: (s) => <Cloud size={s} />,
  flask: (s) => <FlaskConical size={s} />,
  shield: (s) => <ShieldCheck size={s} />,
  users: (s) => <Users size={s} />,
  building: (s) => <Building2 size={s} />,
  globe: (s) => <Globe size={s} />,
  database: (s) => <Database size={s} />,
  cpu: (s) => <Cpu size={s} />,
  rocket: (s) => <Rocket size={s} />,
  wrench: (s) => <Wrench size={s} />,
  star: (s) => <Star size={s} />,
  home: (s) => <House size={s} />,
  laptop: (s) => <Laptop size={s} />,
  box: (s) => <Box size={s} />,
};

export const TAG_COLORS = ["#6366f1", "#2563eb", "#0891b2", "#0d9488", "#16a34a", "#ca8a04", "#ea580c", "#dc2626", "#db2777", "#9333ea", "#64748b"];

export function TagGlyph({ tag, size = 14 }: { tag: Pick<Tag, "icon">; size?: number }) {
  return <>{(TAG_ICONS[tag.icon] ?? TAG_ICONS.tag)(size)}</>;
}

/** A tag as a small coloured pill. Optional `count`, `active` and click handler make it a filter. */
export const StatusDot = ({ s }: { s: { status: string } }) => <span className={`dot ${s.status === "ok" ? "good" : s.status === "warning" ? "warn" : s.status === "critical" ? "crit" : ""}`} />;

export function TagChip({ tag, count, active, onClick, size = "md" }: { tag: Tag; count?: number; active?: boolean; onClick?: () => void; size?: "sm" | "md" }) {
  const style = { "--tag": tag.color } as React.CSSProperties;
  const cls = `tag-chip ${size} ${active ? "active" : ""} ${onClick ? "click" : ""}`;
  const body = (
    <>
      <TagGlyph tag={tag} size={size === "sm" ? 11 : 13} />
      <span className="ellipsis">{tag.name}</span>
      {count !== undefined && <span className="n">{count}</span>}
    </>
  );
  return onClick ? (
    <button className={cls} style={style} onClick={onClick} aria-pressed={active}>{body}</button>
  ) : (
    <span className={cls} style={style}>{body}</span>
  );
}
