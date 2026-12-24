import { lazy, Suspense } from "react";
import type { EditorProps } from "./CodeEditorImpl";
import { Spinner } from "./ui";

// The editor is large; it is only loaded by screens that show code.
const Impl = lazy(() => import("./CodeEditorImpl"));

export function CodeEditor(p: EditorProps) {
  return (
    <Suspense fallback={<div className="code-ed" style={{ height: p.height ?? "420px", display: "grid", placeItems: "center" }}><Spinner /></div>}>
      <Impl {...p} />
    </Suspense>
  );
}
