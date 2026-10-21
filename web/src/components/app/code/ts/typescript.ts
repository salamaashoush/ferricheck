import type { Completion, CompletionContext, CompletionResult } from "@codemirror/autocomplete";
import { linter, lintGutter } from "@codemirror/lint";
import type { Diagnostic } from "@codemirror/lint";
import { EditorState } from "@codemirror/state";
import type { Extension } from "@codemirror/state";
import { hoverTooltip } from "@codemirror/view";
import type { EditorView } from "@codemirror/view";
import type {
  Details,
  QuickInfo,
  Request,
  Response,
  WorkerCompletion,
  WorkerDiagnostic,
} from "#/components/app/code/ts/protocol";

type Call = Request extends infer R ? (R extends Request ? Omit<R, "id"> : never) : never;

let worker: Worker | undefined;
let nextId = 0;
const pending = new Map<number, { resolve: (value: unknown) => void; reject: (reason: unknown) => void }>();

/**
 * One worker for every editor on the page; each request carries the text it
 * is about. A failure yields `fallback`: completion and checking are aids,
 * and the editor works without them.
 */
function call<T>(request: Call, fallback: T): Promise<T> {
  if (!worker) {
    worker = new Worker(new URL("./worker.ts", import.meta.url), { type: "module", name: "typescript" });
    worker.addEventListener("message", (event: MessageEvent<Response>) => {
      const waiting = pending.get(event.data.id);
      if (!waiting) return;
      pending.delete(event.data.id);
      if (event.data.error) waiting.reject(new Error(event.data.error));
      else waiting.resolve(event.data.result);
    });
  }
  const id = nextId++;
  return new Promise<T>((resolve, reject) => {
    pending.set(id, { resolve: resolve as (value: unknown) => void, reject });
    worker?.postMessage({ ...request, id });
  }).catch(() => fallback);
}

function documentation(details: Details): HTMLElement {
  const root = document.createElement("div");
  const signature = document.createElement("code");
  signature.className = "block font-mono whitespace-pre-wrap";
  signature.textContent = details.signature;
  root.append(signature);
  if (details.documentation) {
    const text = document.createElement("p");
    text.className = "mt-1.5 text-muted-foreground whitespace-pre-wrap";
    text.textContent = details.documentation;
    root.append(text);
  }
  return root;
}

async function complete(context: CompletionContext): Promise<CompletionResult | null> {
  const word = context.matchBefore(/[\w$]*/);
  if (!word) return null;
  const before = context.state.sliceDoc(word.from - 1, word.from);
  if (word.from === word.to && !context.explicit && before !== ".") return null;
  const text = context.state.doc.toString();
  const items = await call<WorkerCompletion[]>({ kind: "completions", text, pos: context.pos }, []);
  if (context.aborted || items.length === 0) return null;
  return {
    from: word.from,
    validFor: /^[\w$]*$/,
    options: items.map((item): Completion => ({
      label: item.label,
      type: item.type,
      apply: item.apply,
      boost: item.boost,
      info: async () => {
        const details = await call<Details | null>({ kind: "details", text, pos: context.pos, name: item.label }, null);
        return details ? documentation(details) : null;
      },
    })),
  };
}

const hover = hoverTooltip(async (view: EditorView, pos: number) => {
  const info = await call<QuickInfo | null>({ kind: "quickInfo", text: view.state.doc.toString(), pos }, null);
  if (!info) return null;
  return {
    pos: info.from,
    end: info.to,
    above: true,
    create: () => {
      const dom = documentation(info);
      dom.className = "max-w-xl px-3 py-2 type-meta";
      return { dom };
    },
  };
});

const diagnostics = linter(
  async (view): Promise<Diagnostic[]> => {
    const found = await call<WorkerDiagnostic[]>({ kind: "diagnostics", text: view.state.doc.toString() }, []);
    const length = view.state.doc.length;
    return found.map((d) => ({
      from: Math.min(d.from, length),
      to: Math.min(Math.max(d.to, d.from), length),
      severity: d.severity,
      message: d.message,
      source: "TypeScript",
    }));
  },
  { delay: 500 },
);

/**
 * Completion, hover documentation and type errors from TypeScript, checked
 * against the ferridriver test API the control plane serves. The compiler
 * loads in a worker the first time an editor asks for it.
 */
export function typescriptIntelligence(): Extension {
  return [EditorState.languageData.of(() => [{ autocomplete: complete }]), hover, diagnostics, lintGutter()];
}
