import { useEffect, useRef } from "react";
import { basicSetup } from "codemirror";
import { EditorView, keymap } from "@codemirror/view";
import { Compartment, EditorState, Prec } from "@codemirror/state";
import { HighlightStyle, syntaxHighlighting } from "@codemirror/language";
import { tags } from "@lezer/highlight";
import { yaml } from "@codemirror/lang-yaml";
import { MSSQL, sql, SQLNamespace } from "@codemirror/lang-sql";
import { unifiedMergeView } from "@codemirror/merge";

const colors = HighlightStyle.define([
  { tag: [tags.propertyName, tags.definition(tags.propertyName)], color: "var(--accent-cpu)" },
  { tag: [tags.keyword, tags.operatorKeyword], color: "var(--accent-mem)" },
  { tag: [tags.string, tags.special(tags.string)], color: "var(--good-text)" },
  { tag: [tags.number, tags.bool, tags.null], color: "var(--accent-up)" },
  { tag: tags.comment, color: "var(--text-3)", fontStyle: "italic" },
  { tag: [tags.typeName, tags.standard(tags.name)], color: "var(--accent-net)" },
]);

export interface EditorProps {
  value: string;
  onChange?: (v: string) => void;
  lang: "yaml" | "sql";
  readOnly?: boolean;
  height?: string;
  /** SQL completion: { "schema.table": [columns] }. */
  schema?: SQLNamespace;
  /** Ctrl/Cmd+Enter. Receives the selection when there is one, else the whole text. */
  onRun?: (text: string) => void;
  /** Show the changes against this text. */
  original?: string;
  label?: string;
}

export default function CodeEditorImpl({ value, onChange, lang, readOnly, height = "420px", schema, onRun, original, label }: EditorProps) {
  const box = useRef<HTMLDivElement>(null);
  const view = useRef<EditorView | null>(null);
  const cb = useRef({ onChange, onRun });
  cb.current = { onChange, onRun };
  const langC = useRef(new Compartment());
  const roC = useRef(new Compartment());
  const mk = () => (lang === "yaml" ? yaml() : sql({ dialect: MSSQL, schema, upperCaseKeywords: true, defaultSchema: "dbo" }));
  const ro = () => [EditorState.readOnly.of(!!readOnly), EditorView.editable.of(!readOnly || original != null)];
  useEffect(() => {
    const v = new EditorView({
      parent: box.current!,
      state: EditorState.create({
        doc: value,
        extensions: [
          Prec.highest(
            keymap.of([
              {
                key: "Mod-Enter",
                run: (e) => {
                  if (!cb.current.onRun) return false;
                  const s = e.state.selection.main;
                  cb.current.onRun(s.empty ? e.state.doc.toString() : e.state.sliceDoc(s.from, s.to));
                  return true;
                },
              },
            ]),
          ),
          basicSetup,
          syntaxHighlighting(colors),
          langC.current.of(mk()),
          roC.current.of(ro()),
          EditorState.tabSize.of(2),
          EditorView.contentAttributes.of({ "aria-label": label ?? (lang === "yaml" ? "YAML" : "SQL") }),
          EditorView.updateListener.of((u) => u.docChanged && cb.current.onChange?.(u.state.doc.toString())),
          ...(original != null ? [unifiedMergeView({ original, mergeControls: false, collapseUnchanged: { margin: 3, minSize: 6 }, highlightChanges: true })] : []),
        ],
      }),
    });
    view.current = v;
    return () => v.destroy();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [original, lang]);
  useEffect(() => {
    const v = view.current;
    if (v && v.state.doc.toString() !== value) v.dispatch({ changes: { from: 0, to: v.state.doc.length, insert: value } });
  }, [value]);
  useEffect(() => {
    view.current?.dispatch({ effects: [langC.current.reconfigure(mk()), roC.current.reconfigure(ro())] });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [schema, readOnly]);
  return <div ref={box} className="code-ed" style={{ height }} />;
}

/** Selected text, or everything. */
export function selectionOf(el: HTMLElement | null): string | null {
  const v = el?.querySelector<HTMLElement>(".cm-editor");
  const e = v && EditorView.findFromDOM(v);
  if (!e) return null;
  const s = e.state.selection.main;
  return s.empty ? e.state.doc.toString() : e.state.sliceDoc(s.from, s.to);
}
