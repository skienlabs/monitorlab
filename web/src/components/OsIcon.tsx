import { useState } from "react";
import { Server } from "lucide-react";

/** OS logo from /os/*.svg, falling back to a generic glyph. */
export function OsIcon({ os, size = 20, name }: { os?: string | null; size?: number; name?: string }) {
  const [broken, setBroken] = useState(false);
  // Drop your own logo files into web/public/os/ (windows.svg, ubuntu.svg, linux.svg, macos.svg) and they are used automatically.
  const key = os === "windows" ? "windows" : os === "macos" ? "macos" : (name ?? "").toLowerCase().includes("ubuntu") ? "ubuntu" : os === "linux" ? "linux" : "";
  if (key && !broken)
    return <img src={`/os/${key}.svg`} width={size} height={size} alt="" aria-hidden onError={() => setBroken(true)} style={{ objectFit: "contain" }} />;
  return <Glyph os={os} size={size} />;
}

function Glyph({ os, size }: { os?: string | null; size: number }) {
  if (os === "windows")
    return (
      <svg width={size} height={size} viewBox="0 0 24 24" aria-label="Windows" role="img">
        <rect x="3" y="3" width="8" height="8" rx="1.5" fill="currentColor" opacity="0.9" />
        <rect x="13" y="3" width="8" height="8" rx="1.5" fill="currentColor" opacity="0.7" />
        <rect x="3" y="13" width="8" height="8" rx="1.5" fill="currentColor" opacity="0.7" />
        <rect x="13" y="13" width="8" height="8" rx="1.5" fill="currentColor" opacity="0.9" />
      </svg>
    );
  if (os === "macos")
    return (
      <svg width={size} height={size} viewBox="0 0 24 24" aria-label="macOS" role="img" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
        <rect x="3" y="4" width="18" height="12" rx="2" />
        <path d="M8 20h8M12 16v4" />
      </svg>
    );
  if (os === "linux")
    return (
      <svg width={size} height={size} viewBox="0 0 24 24" aria-label="Linux" role="img" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
        <rect x="3" y="4" width="18" height="16" rx="3" />
        <path d="M7 10l3 2-3 2M12 15h5" />
      </svg>
    );
  return <Server size={size} />;
}

/** Product logos shipped in /brand (SQL Server, Docker, Kubernetes, Azure SQL). */
export function BrandIcon({ brand, size = 16 }: { brand: "sqlserver" | "docker" | "kubernetes" | "azure-sql" | "postgresql" | "powershell" | "iis"; size?: number }) {
  const file = brand === "docker" ? "docker.svg" : brand === "kubernetes" ? "kubernetes.svg" : brand === "azure-sql" ? "azure-sql.svg" : brand === "postgresql" ? "postgresql.svg" : brand === "powershell" ? "powershell.svg" : brand === "iis" ? "iis.png" : "sqlserver.svg";
  return <img src={`/brand/${file}`} width={size} height={size} alt="" aria-hidden style={{ objectFit: "contain", flex: "none" }} />;
}
