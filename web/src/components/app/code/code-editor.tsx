import { autocompletion, closeBrackets, closeBracketsKeymap, completionKeymap } from "@codemirror/autocomplete";
import type { CompletionContext, CompletionResult } from "@codemirror/autocomplete";
import { defaultKeymap, history, historyKeymap, indentWithTab } from "@codemirror/commands";
import { bracketMatching, foldGutter, foldKeymap, indentOnInput, syntaxHighlighting } from "@codemirror/language";
import { highlightSelectionMatches, searchKeymap } from "@codemirror/search";
import { Compartment, EditorState, Prec } from "@codemirror/state";
import type { Extension } from "@codemirror/state";
import {
  drawSelection,
  dropCursor,
  EditorView,
  highlightActiveLine,
  highlightActiveLineGutter,
  keymap,
  lineNumbers,
  placeholder as placeholderText,
  rectangularSelection,
} from "@codemirror/view";
import { useEffect, useMemo, useRef, useState } from "react";
import { cn } from "cn";
import { highlight } from "#/components/app/code/highlight";
import { languageSupport } from "#/components/app/code/languages";
import { codeHighlighter } from "#/components/app/code/syntax";
import type { CodeLanguage } from "#/components/app/code/syntax";

export const editorTheme = EditorView.theme({
  "&": {
    color: "var(--foreground)",
    backgroundColor: "transparent",
    fontSize: "0.75rem",
    height: "100%",
  },
  "&.cm-focused": { outline: "none" },
  ".cm-scroller": {
    fontFamily: "var(--font-mono)",
    lineHeight: "1.25rem",
    overflow: "auto",
  },
  ".cm-content": { padding: "0.5rem 0", caretColor: "var(--foreground)" },
  ".cm-line": { padding: "0 0.75rem 0 0.5rem" },
  ".cm-gutters": {
    backgroundColor: "var(--sunken)",
    color: "var(--faint-foreground)",
    borderRight: "1px solid var(--border)",
  },
  ".cm-lineNumbers .cm-gutterElement": { padding: "0 0.5rem 0 0.75rem", minWidth: "2.5rem" },
  ".cm-foldGutter .cm-gutterElement": { padding: "0 0.25rem", cursor: "pointer" },
  ".cm-activeLine": { backgroundColor: "color-mix(in oklch, var(--muted) 70%, transparent)" },
  ".cm-activeLineGutter": { backgroundColor: "var(--muted)", color: "var(--foreground)" },
  ".cm-cursor, .cm-dropCursor": { borderLeftColor: "var(--foreground)" },
  "&.cm-focused > .cm-scroller > .cm-selectionLayer .cm-selectionBackground, .cm-selectionBackground, .cm-content ::selection":
    { backgroundColor: "color-mix(in oklch, var(--primary) 22%, transparent)" },
  ".cm-selectionMatch": { backgroundColor: "color-mix(in oklch, var(--primary) 12%, transparent)" },
  "&.cm-focused .cm-matchingBracket": {
    backgroundColor: "color-mix(in oklch, var(--primary) 16%, transparent)",
    outline: "1px solid color-mix(in oklch, var(--primary) 40%, transparent)",
  },
  ".cm-placeholder": { color: "var(--faint-foreground)" },
  ".cm-tooltip": {
    backgroundColor: "var(--popover)",
    color: "var(--popover-foreground)",
    border: "none",
    borderRadius: "calc(var(--radius) - 2px)",
    boxShadow: "var(--shadow-md)",
    overflow: "hidden",
  },
  ".cm-tooltip-autocomplete > ul": { fontFamily: "var(--font-mono)", fontSize: "0.75rem", maxHeight: "16rem" },
  ".cm-tooltip-autocomplete > ul > li": { padding: "0.125rem 0.5rem", lineHeight: "1.25rem" },
  ".cm-tooltip.cm-tooltip-autocomplete > ul > li[aria-selected]": {
    backgroundColor: "color-mix(in oklch, var(--primary) 14%, var(--popover))",
    color: "var(--popover-foreground)",
  },
  ".cm-completionDetail": { color: "var(--muted-foreground)", fontStyle: "normal", marginLeft: "0.75rem" },
  ".cm-completionInfo": { padding: "0.5rem 0.75rem", maxWidth: "28rem", fontSize: "0.75rem" },
  ".cm-completionMatchedText": { textDecoration: "none", color: "var(--link)", fontWeight: "600" },
  ".cm-panels": { backgroundColor: "var(--sunken)", color: "var(--foreground)" },
  ".cm-panels.cm-panels-bottom": { borderTop: "1px solid var(--border)" },
  ".cm-panels.cm-panels-top": { borderBottom: "1px solid var(--border)" },
  ".cm-search": { fontSize: "0.75rem", padding: "0.375rem 0.5rem" },
  ".cm-textfield": {
    border: "1px solid var(--input)",
    borderRadius: "calc(var(--radius) - 4px)",
    backgroundColor: "var(--card)",
    padding: "0.125rem 0.375rem",
  },
  ".cm-button": {
    backgroundImage: "none",
    backgroundColor: "var(--card)",
    border: "1px solid var(--input)",
    borderRadius: "calc(var(--radius) - 4px)",
    padding: "0.125rem 0.5rem",
  },
  ".cm-diagnostic": { padding: "0.25rem 0.5rem", borderLeftWidth: "3px" },
  ".cm-diagnostic-error": { borderLeftColor: "var(--bad)" },
  ".cm-diagnostic-warning": { borderLeftColor: "var(--warn)" },
  ".cm-diagnostic-info": { borderLeftColor: "var(--info)" },
  ".cm-lintRange-error": {
    backgroundImage: "none",
    textDecoration: "underline wavy var(--bad)",
    textUnderlineOffset: "3px",
  },
  ".cm-lintRange-warning": {
    backgroundImage: "none",
    textDecoration: "underline wavy var(--warn)",
    textUnderlineOffset: "3px",
  },
  ".cm-tooltip-hover": { maxWidth: "36rem" },
});

/**
 * Completes secret and variable names: after `process.env.` in a script,
 * and after `{{` in a template, where the closing braces come with the name.
 */
function variableCompletions(names: readonly string[], secrets: readonly string[], language: CodeLanguage) {
  const script = language === "typescript" || language === "javascript";
  const detail = (name: string) => (secrets.includes(name) ? "secret" : "variable");
  return (context: CompletionContext): CompletionResult | null => {
    if (names.length === 0) return null;
    if (script) {
      const env = context.matchBefore(/process\.env\.\w*/);
      if (!env) return null;
      return {
        from: env.from + "process.env.".length,
        options: names.map((name) => ({ label: name, type: "variable", detail: detail(name) })),
        validFor: /^\w*$/,
      };
    }
    const template = context.matchBefore(/\{\{\w*/);
    if (!template) return null;
    const after = context.state.sliceDoc(context.pos, context.pos + 2);
    return {
      from: template.from + 2,
      options: names.map((name) => ({
        label: name,
        type: "variable",
        detail: detail(name),
        apply: after === "}}" ? name : `${name}}}`,
      })),
      validFor: /^\w*$/,
    };
  };
}

export type CodeEditorProps = {
  value: string;
  onChange?: (value: string) => void;
  language: CodeLanguage;
  id?: string;
  "aria-label"?: string;
  "aria-describedby"?: string;
  "aria-invalid"?: boolean;
  /** Names offered after `process.env.` or `{{`. */
  variables?: readonly string[];
  /** Which of `variables` are secrets, as the completion list labels them. */
  secrets?: readonly string[];
  placeholder?: string;
  readOnly?: boolean;
  /** Runs on Cmd/Ctrl+Enter. */
  onRun?: () => void;
  /** Language intelligence beyond highlighting, such as type-aware completion. */
  extensions?: Extension;
  lineNumbers?: boolean;
  className?: string;
};

/**
 * CodeMirror, themed from the design tokens. Until it mounts on the client,
 * the same text renders highlighted in a `pre` of the same metrics, so server
 * output and the first paint match what the editor shows.
 */
export function CodeEditor({
  value,
  onChange,
  language,
  id,
  "aria-label": ariaLabel,
  "aria-describedby": ariaDescribedBy,
  "aria-invalid": ariaInvalid,
  variables = [],
  secrets = [],
  placeholder,
  readOnly = false,
  onRun,
  extensions = [],
  lineNumbers: showLineNumbers = true,
  className,
}: CodeEditorProps) {
  const host = useRef<HTMLDivElement>(null);
  const view = useRef<EditorView>(null);
  const [mounted, setMounted] = useState(false);
  const compartments = useMemo(
    () => ({
      language: new Compartment(),
      completion: new Compartment(),
      readOnly: new Compartment(),
      extra: new Compartment(),
      attributes: new Compartment(),
    }),
    [],
  );
  // Handlers change identity every render; the editor reads the latest.
  const handlers = useRef({ onChange, onRun });
  useEffect(() => {
    handlers.current = { onChange, onRun };
  });

  const attributes = useMemo(() => {
    const attrs: Record<string, string> = { "aria-multiline": "true" };
    if (id) attrs.id = id;
    if (ariaLabel) attrs["aria-label"] = ariaLabel;
    if (ariaDescribedBy) attrs["aria-describedby"] = ariaDescribedBy;
    if (ariaInvalid) attrs["aria-invalid"] = "true";
    return EditorView.contentAttributes.of(attrs);
  }, [id, ariaLabel, ariaDescribedBy, ariaInvalid]);

  // Initial options captured once for the mount effect; subsequent effects reconfigure compartments in place.
  const initialConfig = useRef({ value, showLineNumbers, placeholder, language, readOnly, extensions, attributes });

  useEffect(() => {
    if (!host.current) return;
    const initial = initialConfig.current;
    const created = new EditorView({
      parent: host.current,
      state: EditorState.create({
        doc: initial.value,
        extensions: [
          initial.showLineNumbers ? [lineNumbers(), highlightActiveLineGutter(), foldGutter()] : [],
          history(),
          drawSelection(),
          dropCursor(),
          indentOnInput(),
          bracketMatching(),
          closeBrackets(),
          rectangularSelection(),
          highlightActiveLine(),
          highlightSelectionMatches(),
          syntaxHighlighting(codeHighlighter),
          autocompletion({ activateOnTyping: true, icons: false }),
          Prec.highest(
            keymap.of([
              {
                key: "Mod-Enter",
                run: () => {
                  if (!handlers.current.onRun) return false;
                  handlers.current.onRun();
                  return true;
                },
              },
            ]),
          ),
          keymap.of([
            ...closeBracketsKeymap,
            ...defaultKeymap,
            ...searchKeymap,
            ...historyKeymap,
            ...foldKeymap,
            ...completionKeymap,
            indentWithTab,
          ]),
          initial.placeholder ? placeholderText(initial.placeholder) : [],
          editorTheme,
          compartments.language.of(languageSupport(initial.language)),
          compartments.completion.of([]),
          compartments.readOnly.of([
            EditorState.readOnly.of(initial.readOnly),
            EditorView.editable.of(!initial.readOnly),
          ]),
          compartments.extra.of(initial.extensions),
          compartments.attributes.of(initial.attributes),
          EditorView.updateListener.of((update) => {
            if (update.docChanged) handlers.current.onChange?.(update.state.doc.toString());
          }),
        ],
      }),
    });
    view.current = created;
    setMounted(true);
    return () => {
      created.destroy();
      view.current = null;
    };
  }, [compartments]);

  useEffect(() => {
    view.current?.dispatch({ effects: compartments.language.reconfigure(languageSupport(language)) });
  }, [language, compartments]);

  // `variables` is usually a fresh array holding the same names.
  const variableKey = variables.join("\n");
  const secretKey = secrets.join("\n");
  useEffect(() => {
    const source = variableCompletions(
      variableKey ? variableKey.split("\n") : [],
      secretKey ? secretKey.split("\n") : [],
      language,
    );
    view.current?.dispatch({
      effects: compartments.completion.reconfigure(EditorState.languageData.of(() => [{ autocomplete: source }])),
    });
  }, [variableKey, secretKey, language, compartments]);

  useEffect(() => {
    view.current?.dispatch({
      effects: compartments.readOnly.reconfigure([
        EditorState.readOnly.of(readOnly),
        EditorView.editable.of(!readOnly),
      ]),
    });
  }, [readOnly, compartments]);

  useEffect(() => {
    view.current?.dispatch({ effects: compartments.extra.reconfigure(extensions) });
  }, [extensions, compartments]);

  useEffect(() => {
    view.current?.dispatch({ effects: compartments.attributes.reconfigure(attributes) });
  }, [attributes, compartments]);

  // A value set from outside (a reset, an applied fix) replaces the document.
  useEffect(() => {
    const current = view.current;
    if (!current || current.state.doc.toString() === value) return;
    current.dispatch({ changes: { from: 0, to: current.state.doc.length, insert: value } });
  }, [value]);

  const fallback = useMemo(() => (mounted ? null : highlight(value, language)), [mounted, value, language]);

  return (
    <div
      data-slot="code-editor"
      aria-invalid={ariaInvalid || undefined}
      className={cn(
        "relative flex min-h-40 overflow-hidden rounded-md border border-input bg-card shadow-xs transition-[color,box-shadow] focus-within:border-ring focus-within:ring-[3px] focus-within:ring-ring/50 aria-invalid:border-destructive aria-invalid:ring-destructive/20 dark:bg-input/30",
        readOnly && "bg-sunken",
        className,
      )}
    >
      <div ref={host} className="min-w-0 flex-1 [&_.cm-editor]:h-full" />
      {!mounted && (
        <pre
          aria-hidden
          className={cn(
            "absolute inset-0 overflow-hidden py-2 font-mono text-xs leading-5 whitespace-pre",
            showLineNumbers ? "pl-[4.25rem]" : "pl-2",
          )}
        >
          {fallback}
        </pre>
      )}
    </div>
  );
}
