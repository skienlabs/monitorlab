/** Large gauge for the headline cards; colour follows the thresholds. */
export function BigRing({ value, warn, crit, invert }: { value: number; warn: number; crit: number; invert?: boolean }) {
  const v = Math.max(0, Math.min(100, value));
  const r = 34;
  const c = 2 * Math.PI * r;
  const tone = invert ? (v <= crit ? "crit" : v <= warn ? "warn" : "ok") : v >= crit ? "crit" : v >= warn ? "warn" : "ok";
  return (
    <div className={`bigring ${tone}`}>
      <svg viewBox="0 0 80 80" width="92" height="92" aria-hidden>
        <circle cx="40" cy="40" r={r} className="track" />
        <circle cx="40" cy="40" r={r} className="arc" strokeDasharray={`${(v / 100) * c} ${c}`} transform="rotate(-90 40 40)" />
      </svg>
      <span className="num">{v < 10 ? v.toFixed(1) : v >= 99.95 ? "100" : v < 100 && invert ? v.toFixed(1) : Math.round(v)}<small>%</small></span>
    </div>
  );
}

