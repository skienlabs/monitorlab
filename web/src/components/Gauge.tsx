import { ReactNode } from "react";

/** Point on the dial: 0 % at the lower left, 100 % at the lower right, 270° in between. */
function pt(c: number, r: number, v: number): [number, number] {
  const a = ((135 + v * 2.7) * Math.PI) / 180;
  return [c + r * Math.cos(a), c + r * Math.sin(a)];
}
function arc(c: number, r: number, from: number, to: number) {
  const [x0, y0] = pt(c, r, from);
  const [x1, y1] = pt(c, r, to);
  return `M${x0.toFixed(2)} ${y0.toFixed(2)}A${r} ${r} 0 ${(to - from) * 2.7 > 180 ? 1 : 0} 1 ${x1.toFixed(2)} ${y1.toFixed(2)}`;
}

/** A dial with its warning and critical range marked on the rim. `invert`: low values are the bad ones. */
export function Gauge({ value, warn, crit, invert, size, decimals, children }: { value: number | null | undefined; warn: number; crit: number; invert?: boolean; size?: number; decimals?: number; children?: ReactNode }) {
  const v = Math.max(0, Math.min(100, value ?? 0));
  const tone = value == null ? "" : invert ? (v <= crit ? "crit" : v <= warn ? "warn" : "") : v >= crit ? "crit" : v >= warn ? "warn" : "";
  const big = (size ?? 0) > 70;
  const w = big ? 6 : 7;
  const C = 50;
  const R = 40;
  const len = 2 * Math.PI * R * 0.75;
  const text = value == null ? "—" : decimals != null ? v.toFixed(v >= 99.995 ? 0 : decimals) : v < 9.95 && v > 0 ? v.toFixed(1) : String(Math.round(v));
  return (
    <span className={`gauge ${tone}`} style={size ? { width: size } : undefined} role="img" aria-label={`${text} percent`}>
      <svg viewBox="4 4 92 82" aria-hidden>
        <path className="g-track" d={arc(C, R, 0, 100)} strokeWidth={w} />
        <path className="g-arc" d={arc(C, R, 0, 100)} strokeWidth={w} strokeDasharray={`${(v / 100) * len} ${len * 2}`} />
        {invert ? (
          <>
            <path className="g-c" d={arc(C, R + w / 2 + 2, 0, crit)} strokeWidth={1.6} />
            <path className="g-w" d={arc(C, R + w / 2 + 2, crit + 0.5, warn)} strokeWidth={1.6} />
          </>
        ) : (
          <>
            <path className="g-w" d={arc(C, R + w / 2 + 2, warn, crit - 0.6)} strokeWidth={1.6} />
            <path className="g-c" d={arc(C, R + w / 2 + 2, crit, 100)} strokeWidth={1.6} />
          </>
        )}
      </svg>
      <span className="g-num" style={big ? { fontSize: Math.round((size ?? 90) * (decimals ? 0.22 : 0.27)) } : undefined}>{children ?? <>{text}<small>%</small></>}</span>
    </span>
  );
}

/** Small line without axes. `max` fixes the top (100 for percentages). */
export function Spark({ values, color, max, height = 26, title }: { values: (number | null)[]; color: string; max?: number; height?: number; title?: string }) {
  const W = 100;
  const top = max ?? Math.max(1e-9, ...values.map((v) => v ?? 0)) * 1.1;
  const n = Math.max(1, values.length - 1);
  // Gaps stay gaps: a server that was off must not look like a straight line.
  const runs: [number, number][][] = [];
  let cur: [number, number][] = [];
  values.forEach((v, i) => {
    if (v == null) {
      if (cur.length) runs.push(cur);
      cur = [];
    } else cur.push([(i / n) * W, height - 1.5 - (Math.min(v, top) / top) * (height - 3)]);
  });
  if (cur.length) runs.push(cur);
  const line = (r: [number, number][]) => r.map(([x, y], i) => `${i ? "L" : "M"}${x.toFixed(2)} ${y.toFixed(2)}`).join("");
  return (
    <svg className="spark" viewBox={`0 0 ${W} ${height}`} preserveAspectRatio="none" height={height} role="img" aria-label={title}>
      <line x1="0" x2={W} y1={height - 0.5} y2={height - 0.5} stroke="var(--outline-soft)" strokeWidth="1" vectorEffect="non-scaling-stroke" />
      {runs.map((r, i) =>
        r.length === 1 ? (
          <line key={i} x1={r[0][0]} x2={r[0][0] + 0.8} y1={r[0][1]} y2={r[0][1]} stroke={color} strokeWidth="1.6" vectorEffect="non-scaling-stroke" />
        ) : (
          <g key={i}>
            <path d={`${line(r)}L${r[r.length - 1][0].toFixed(2)} ${height}L${r[0][0].toFixed(2)} ${height}Z`} fill={color} opacity="0.13" />
            <path d={line(r)} fill="none" stroke={color} strokeWidth="1.6" strokeLinejoin="round" vectorEffect="non-scaling-stroke" />
          </g>
        ),
      )}
    </svg>
  );
}
