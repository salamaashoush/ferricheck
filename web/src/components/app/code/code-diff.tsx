import { MergeView } from "@codemirror/merge";
import { syntaxHighlighting } from "@codemirror/language";
import { EditorState } from "@codemirror/state";
import { EditorView, lineNumbers } from "@codemirror/view";
import { useEffect, useRef } from "react";
import { cn } from "cn";
import { editorTheme } from "#/components/app/code/code-editor";
import { languageSupport } from "#/components/app/code/languages";
import { codeHighlighter } from "#/components/app/code/syntax";
import type { CodeLanguage } from "#/components/app/code/syntax";

const diffTheme = EditorView.theme({
  "&.cm-merge-a .cm-changedLine, .cm-deletedChunk": { backgroundColor: "var(--bad-subtle)" },
  "&.cm-merge-b .cm-changedLine, .cm-inlineChangedLine": { backgroundColor: "var(--ok-subtle)" },
  "&.cm-merge-a .cm-changedText, .cm-deletedChunk .cm-deletedText": {
    background: "color-mix(in oklch, var(--bad) 28%, transparent)",
  },
  "&.cm-merge-b .cm-changedText": { background: "color-mix(in oklch, var(--ok) 28%, transparent)" },
  ".cm-collapsedLines": {
    backgroundColor: "var(--sunken)",
    color: "var(--muted-foreground)",
    backgroundImage: "none",
    fontFamily: "var(--font-sans)",
  },
});

/**
 * Two versions of a text side by side, read-only, unchanged stretches
 * collapsed: what a proposed change would do before anyone applies it.
 */
export function CodeDiff({
  before,
  after,
  language,
  className,
}: {
  before: string;
  after: string;
  language: CodeLanguage;
  className?: string;
}) {
  const host = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!host.current) return;
    const extensions = [
      lineNumbers(),
      syntaxHighlighting(codeHighlighter),
      languageSupport(language),
      editorTheme,
      diffTheme,
      EditorState.readOnly.of(true),
      EditorView.editable.of(false),
    ];
    const view = new MergeView({
      parent: host.current,
      a: { doc: before, extensions },
      b: { doc: after, extensions },
      collapseUnchanged: { margin: 3, minSize: 6 },
      gutter: true,
    });
    return () => view.destroy();
  }, [before, after, language]);
  return (
    <div ref={host} className={cn("overflow-auto rounded-md border bg-card [&_.cm-mergeView]:min-h-full", className)} />
  );
}
