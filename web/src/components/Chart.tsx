import { useEffect, useMemo, useRef, useState } from "react";
import uPlot from "uplot";
import "uplot/dist/uPlot.min.css";
import { useTheme } from "../theme";

export interface SeriesDef {
  label: string;
  values: (number | null)[];
  /** CSS custom property holding the color, e.g. "--series-1". */
  color: string;
  /** Optional second value shown next to the main one in the tooltip, e.g. absolute RAM used. Same length as ts. */
  detail?: (string | null)[];
}

export interface ChartMark {
  ts: number; // unix seconds
  text: string;
  kind?: "change" | "problem" | "alert";
}

interface Props {
  ts: number[]; // unix seconds
  series: SeriesDef[];
  fmt: (v: number) => string;
  height?: number;
  /** Fixed upper bound (e.g. 100 for percentages). */
  yMax?: number;
  /** Show time with seconds (live charts). */
  live?: boolean;
  empty?: string;
  /** Smallest y-axis ceiling, so near-zero data does not produce duplicate tick labels. */
  minTop?: number;
  /** The line takes the warning / critical colour above these values. */
  thresholds?: { warn: number; crit: number };
  /** Horizontal lines with a name, e.g. a memory limit. */
  refs?: { value: number; label: string }[];
  /** Charts with the same key share their time cursor and zoom. */
  sync?: string;
  marks?: ChartMark[];
}

function cssVar(name: string) {
  return getComputedStyle(document.documentElement).getPropertyValue(name).trim() || "#888";
}

function hexAlpha(hex: string, a: number) {
  const h = hex.replace("#", "");
  if (h.length !== 6) return hex;
  const n = parseInt(h, 16);
  return `rgba(${(n >> 16) & 255}, ${(n >> 8) & 255}, ${n & 255}, ${a})`;
}

const esc = (s: string) => s.replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c]!);

function tooltipPlugin(fmt: (v: number) => string, labels: string[], colors: string[], live: boolean, detail: (series: number, idx: number) => string | null): uPlot.Plugin {
  let tip: HTMLDivElement;
  let inside = false;
  return {
    hooks: {
      init: (u) => {
        tip = document.createElement("div");
        tip.className = "chart-tip";
        tip.style.display = "none";
        u.over.appendChild(tip);
        u.over.addEventListener("mouseleave", () => {
          inside = false;
          tip.style.display = "none";
        });
        u.over.addEventListener("mouseenter", () => (inside = true));
      },
      setCursor: (u) => {
        const idx = u.cursor.idx;
        // Charts that only follow another one show the line, not a second tooltip.
        if (!inside || idx == null || u.cursor.left == null || u.cursor.left < 0) {
          tip.style.display = "none";
          return;
        }
        const d = new Date(u.data[0][idx] * 1000);
        const time = d.toLocaleString(undefined, live ? { timeStyle: "medium" } : { month: "short", day: "numeric", hour: "2-digit", minute: "2-digit" });
        let rows = "";
        for (let i = 1; i < u.data.length; i++) {
          if (!u.series[i].show) continue;
          const v = u.data[i][idx];
          const x = detail(i - 1, idx);
          rows += `<div class="r"><i style="background:${colors[i - 1]}"></i>${esc(labels[i - 1])}<b>${v == null ? "—" : (x ? `<span class="d">${esc(x)}</span> ` : "") + esc(fmt(v as number))}</b></div>`;
        }
        tip.innerHTML = `<div class="t">${esc(time)}</div>${rows}`;
        tip.style.display = "block";
        const ow = u.over.clientWidth;
        const tw = tip.offsetWidth;
        const left = u.cursor.left + 14 + tw > ow ? u.cursor.left - tw - 14 : u.cursor.left + 14;
        tip.style.left = `${Math.max(0, left)}px`;
        tip.style.top = `${Math.max(0, (u.cursor.top ?? 0) - 20)}px`;
      },
    },
  };
}

/** Zoom shared between the charts of a sync group. */
const zooms = new Map<string, Set<(z: [number, number] | null) => void>>();

export function TimeChart({ ts, series, fmt, height = 170, yMax, live = false, empty = "No data for this period", minTop = 0, thresholds, refs, sync, marks }: Props) {
  const box = useRef<HTMLDivElement>(null);
  const plot = useRef<uPlot | null>(null);
  const seriesRef = useRef(series);
  seriesRef.current = series;
  const refsRef = useRef(refs);
  refsRef.current = refs;
  const { resolved } = useTheme();
  const [zoom, setZoom] = useState<[number, number] | null>(null);
  const zoomRef = useRef(zoom);
  zoomRef.current = zoom;
  const [off, setOff] = useState<Set<number>>(new Set());
  const [geo, setGeo] = useState<{ left: number; width: number; min: number; max: number } | null>(null);
  const shape = series.map((s) => s.label + s.color).join("|") + JSON.stringify(refs ?? 0);

  const data = useMemo(() => [ts, ...series.map((s) => s.values)] as uPlot.AlignedData, [ts, series]);
  const dataRef = useRef(data);
  dataRef.current = data;

  const share = (z: [number, number] | null) => {
    if (sync && zooms.has(sync)) zooms.get(sync)!.forEach((f) => f(z));
    else setZoom(z);
  };
  const shareRef = useRef(share);
  shareRef.current = share;
  useEffect(() => {
    if (!sync) return;
    const set = zooms.get(sync) ?? new Set();
    zooms.set(sync, set);
    set.add(setZoom);
    return () => {
      set.delete(setZoom);
      if (set.size === 0) zooms.delete(sync);
    };
  }, [sync]);

  useEffect(() => {
    const el = box.current;
    if (!el) return;
    const colors = series.map((s) => cssVar(s.color));
    const grid = cssVar("--chart-grid");
    const axis = cssVar("--chart-axis");
    const [warnC, critC, ink] = [cssVar("--warn"), cssVar("--crit"), cssVar("--text-2")];
    const font = `11.5px ${getComputedStyle(document.body).fontFamily}`;
    const single = series.length === 1;
    /** Vertical gradient over the y scale, changing colour exactly at the thresholds. */
    const byValue = (u: uPlot, base: string, alpha: (c: string, top: boolean) => string) => {
      const { top, height: h } = u.bbox;
      const g = u.ctx.createLinearGradient(0, top, 0, top + h);
      const max = u.scales.y.max ?? 100;
      const at = (v: number) => Math.max(0, Math.min(1, 1 - v / (max || 1)));
      if (thresholds && max > thresholds.warn) {
        g.addColorStop(0, alpha(max > thresholds.crit ? critC : warnC, true));
        if (max > thresholds.crit) {
          g.addColorStop(at(thresholds.crit), alpha(critC, true));
          g.addColorStop(at(thresholds.crit), alpha(warnC, true));
        }
        g.addColorStop(at(thresholds.warn), alpha(warnC, true));
        g.addColorStop(at(thresholds.warn), alpha(base, true));
      } else g.addColorStop(0, alpha(base, true));
      g.addColorStop(1, alpha(base, false));
      return g;
    };
    const opts: uPlot.Options = {
      width: el.clientWidth || 600,
      height,
      legend: { show: false },
      cursor: {
        points: { size: 8, width: 2 },
        drag: { x: true, y: false, setScale: false, dist: 6 },
        y: false,
        ...(sync ? { sync: { key: sync, setSeries: false, scales: ["x", null] as [string, null] } } : {}),
      },
      padding: [8, 22, 0, 0],
      scales: {
        x: { time: true, range: (_u, min, max) => zoomRef.current ?? [min, max] },
        y: {
          range: (_u, _min, max) => {
            if (yMax != null) return [0, Math.max(yMax, max || 0)];
            const r = Math.max(0, ...(refsRef.current ?? []).map((x) => x.value));
            const m = Math.max(max || 0, r);
            return [0, Math.max(m > 0 ? m * 1.15 : 1, minTop)];
          },
        },
      },
      axes: [
        {
          stroke: axis,
          font,
          grid: { show: false },
          ticks: { show: false },
          gap: 6,
          size: 26,
          // Single-line labels sized to the visible span (uPlot's default stacks a date under the first tick).
          values: (u, splits) => {
            const span = (u.scales.x.max ?? 0) - (u.scales.x.min ?? 0);
            return splits.map((v) => {
              const d = new Date(v * 1000);
              if (span > 3 * 86400) return d.toLocaleDateString(undefined, { month: "short", day: "numeric" });
              if (span > 86400) return d.toLocaleString(undefined, { weekday: "short", hour: "2-digit", minute: "2-digit" });
              return d.toLocaleTimeString(undefined, span < 600 ? { hour: "2-digit", minute: "2-digit", second: "2-digit" } : { hour: "2-digit", minute: "2-digit" });
            });
          },
        },
        {
          stroke: axis,
          font,
          grid: { stroke: grid, width: 1 },
          ticks: { show: false },
          size: (_u, vals) => Math.max(36, ...(vals ?? []).map((v) => String(v).length * 6.6 + 12)),
          gap: 6,
          space: 34,
          values: (_u, splits) => splits.map((v) => fmt(v)),
        },
      ],
      series: [
        {},
        ...series.map((s, i) => ({
          label: s.label,
          stroke: thresholds ? (u: uPlot) => byValue(u, colors[i], (c) => c) : colors[i],
          width: 1.75,
          points: { show: false },
          fill: (u: uPlot) => byValue(u, colors[i], (c, top) => hexAlpha(c, top ? (single ? 0.24 : 0.12) : 0.01)),
          spanGaps: false,
          show: !off.has(i),
        })),
      ],
      hooks: {
        draw: [
          (u) => {
            const c = u.ctx;
            const dpr = devicePixelRatio || 1;
            for (const r of refsRef.current ?? []) {
              const y = u.valToPos(r.value, "y", true);
              c.save();
              c.strokeStyle = ink;
              c.lineWidth = 1.5 * dpr;
              c.setLineDash([6 * dpr, 4 * dpr]);
              c.beginPath();
              c.moveTo(u.bbox.left, y);
              c.lineTo(u.bbox.left + u.bbox.width, y);
              c.stroke();
              c.fillStyle = ink;
              c.font = `${11 * dpr}px ${getComputedStyle(document.body).fontFamily}`;
              c.textAlign = "right";
              c.fillText(`${r.label} ${fmt(r.value)}`, u.bbox.left + u.bbox.width - 4 * dpr, y - 5 * dpr);
              c.restore();
            }
            const next = { left: u.bbox.left / dpr, width: u.bbox.width / dpr, min: u.scales.x.min ?? 0, max: u.scales.x.max ?? 0 };
            queueMicrotask(() => setGeo((g) => (g && g.left === next.left && g.width === next.width && g.min === next.min && g.max === next.max ? g : next)));
          },
        ],
        setSelect: [
          (u) => {
            if (u.select.width < 8) return;
            const a = u.posToVal(u.select.left, "x");
            const b = u.posToVal(u.select.left + u.select.width, "x");
            u.setSelect({ left: 0, top: 0, width: 0, height: 0 }, false);
            if (b - a > 5) shareRef.current([a, b]);
          },
        ],
      },
      plugins: [tooltipPlugin(fmt, series.map((s) => s.label), colors, live, (si, i) => seriesRef.current[si]?.detail?.[i] ?? null)],
    };
    plot.current?.destroy();
    plot.current = new uPlot(opts, dataRef.current, el);
    const p = plot.current;
    p.over.addEventListener("dblclick", () => shareRef.current(null));
    const ro = new ResizeObserver(() => {
      if (plot.current && el.clientWidth > 0) plot.current.setSize({ width: el.clientWidth, height });
    });
    ro.observe(el);
    return () => {
      ro.disconnect();
      plot.current?.destroy();
      plot.current = null;
    };
    // recreate only when the shape/theme changes; data updates go through setData
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [shape, resolved, height, yMax, live, minTop, sync, thresholds?.warn, thresholds?.crit]);

  useEffect(() => {
    plot.current?.setData(data);
  }, [data, zoom]);
  useEffect(() => {
    series.forEach((_, i) => plot.current?.setSeries(i + 1, { show: !off.has(i) }));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [off]);

  const stats = useMemo(() => {
    if (series.length < 2) return [];
    return series.map((s) => {
      let last: number | null = null, sum = 0, n = 0, max: number | null = null;
      s.values.forEach((v, i) => {
        if (v == null || (zoom && (ts[i] < zoom[0] || ts[i] > zoom[1]))) return;
        last = v;
        sum += v;
        n++;
        if (max == null || v > max) max = v;
      });
      return { last, avg: n ? sum / n : null, max };
    });
  }, [series, ts, zoom]);
  const f = (v: number | null) => (v == null ? "—" : fmt(v));

  const hasData = ts.length > 1;
  const shown = (marks ?? []).filter((m) => geo && m.ts >= geo.min && m.ts <= geo.max);
  return (
    <div>
      <div className="chart-box" style={{ height }}>
        <div ref={box} style={{ visibility: hasData ? "visible" : "hidden" }} />
        {!hasData && (
          <div className="chart-empty" style={{ position: "absolute", inset: 0 }}>
            {empty}
          </div>
        )}
        {hasData && geo && shown.length > 0 && (
          <div className="chart-marks">
            {shown.map((m, i) => (
              <i key={i} className={m.kind ?? "change"} style={{ left: geo.left + ((m.ts - geo.min) / (geo.max - geo.min || 1)) * geo.width }} title={`${new Date(m.ts * 1000).toLocaleString(undefined, { month: "short", day: "numeric", hour: "2-digit", minute: "2-digit" })}  ${m.text}`} />
            ))}
          </div>
        )}
        {zoom && <button className="btn sm outlined chart-zoom" onClick={() => share(null)}>Reset zoom</button>}
      </div>
      {series.length > 1 && hasData && (
        <div className="lgd">
          <span />
          <span>Last</span>
          <span>Average</span>
          <span>Highest</span>
          {series.map((s, i) => (
            <Row key={s.label} label={s.label} color={s.color} off={off.has(i)} onClick={() => setOff((o) => { const n = new Set(o); n.has(i) ? n.delete(i) : n.add(i); return n.size >= series.length ? new Set() : n; })} vals={[f(stats[i]?.last), f(stats[i]?.avg), f(stats[i]?.max)]} />
          ))}
        </div>
      )}
    </div>
  );
}

function Row({ label, color, off, onClick, vals }: { label: string; color: string; off: boolean; onClick: () => void; vals: string[] }) {
  return (
    <>
      <button type="button" className={off ? "off" : ""} aria-pressed={!off} title={off ? "Show" : "Hide"} onClick={onClick}>
        <i style={{ background: `var(${color})` }} />
        <span className="ellipsis">{label}</span>
      </button>
      {vals.map((v, i) => <b key={i}>{v}</b>)}
    </>
  );
}
