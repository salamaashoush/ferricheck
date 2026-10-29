/// <reference lib="webworker" />
import { createSystem, createVirtualTypeScriptEnvironment } from "@typescript/vfs";
import type { VirtualTypeScriptEnvironment } from "@typescript/vfs";
import ts from "typescript";
import type {
  Request,
  Response,
  ScriptStyle,
  WorkerCompletion,
  WorkerDiagnostic,
} from "#/components/app/code/ts/protocol";

const FILE = "/check.spec.ts";

// Scripts run on a modern runtime and reach into the page through
// `page.evaluate`, so they see ES2023 and the DOM, nothing newer.
const LIBS = import.meta.glob<string>(
  [
    "/node_modules/typescript/lib/lib.es5.d.ts",
    "/node_modules/typescript/lib/lib.es201[5-9]*.d.ts",
    "/node_modules/typescript/lib/lib.es202[0-3]*.d.ts",
    "/node_modules/typescript/lib/lib.decorators*.d.ts",
    "/node_modules/typescript/lib/lib.dom*.d.ts",
    "/node_modules/typescript/lib/lib.scripthost.d.ts",
    "/node_modules/typescript/lib/lib.webworker.importscripts.d.ts",
  ],
  { query: "?raw", import: "default", eager: true },
);

const OPTIONS: ts.CompilerOptions = {
  target: ts.ScriptTarget.ES2022,
  module: ts.ModuleKind.ESNext,
  moduleResolution: ts.ModuleResolutionKind.Bundler,
  lib: ["lib.es2023.d.ts", "lib.dom.d.ts", "lib.dom.iterable.d.ts"],
  types: [],
  // Monitoring scripts are short and written in a hurry; strictness would
  // flag every `querySelector` result rather than real mistakes.
  strict: false,
  noImplicitAny: false,
  skipLibCheck: true,
  noEmit: true,
  allowImportingTsExtensions: true,
  // A plain script has no import or export, and is still a module: its
  // top-level `await` is how every step is written.
  moduleDetection: ts.ModuleDetectionKind.Force,
};

type Types = {
  files: { path: string; content: string }[];
  globals: Record<ScriptStyle, string[]>;
};

let types: Promise<Types> | undefined;
const environments = new Map<ScriptStyle, Promise<VirtualTypeScriptEnvironment>>();

function loadTypes(): Promise<Types> {
  types ??= fetch("/api/v1/editor/types").then(async (response) =>
    response.ok ? ((await response.json()) as Types) : { files: [], globals: { test: [], script: [] } },
  );
  return types;
}

/**
 * One environment per style: the globals a style sees are part of the
 * program, as root files beside the script.
 */
async function loadEnvironment(style: ScriptStyle): Promise<VirtualTypeScriptEnvironment> {
  let env = environments.get(style);
  if (!env) {
    env = (async () => {
      const files = new Map<string, string>();
      for (const [path, content] of Object.entries(LIBS)) files.set(`/${path.split("/").pop()}`, content);
      const loaded = await loadTypes();
      for (const file of loaded.files) files.set(`/${file.path}`, file.content);
      // ferridriver runs Playwright specs unchanged, so either import resolves.
      files.set("/node_modules/@playwright/test/index.d.ts", "export * from '@ferridriver/test';\n");
      // The file system treats empty contents as a missing file.
      files.set(FILE, " ");
      const globals = (loaded.globals[style] ?? []).map((path) => `/${path}`).filter((path) => files.has(path));
      return createVirtualTypeScriptEnvironment(createSystem(files), [FILE, ...globals], ts, OPTIONS);
    })();
    environments.set(style, env);
    // A failed start (the types request, say) is retried on the next request.
    env.catch(() => {
      environments.delete(style);
      types = undefined;
    });
  }
  return env;
}

function sync(environment: VirtualTypeScriptEnvironment, text: string) {
  if (environment.getSourceFile(FILE)?.text !== text) environment.updateFile(FILE, text || " ");
}

const KINDS: Record<string, string> = {
  [ts.ScriptElementKind.functionElement]: "function",
  [ts.ScriptElementKind.localFunctionElement]: "function",
  [ts.ScriptElementKind.memberFunctionElement]: "method",
  [ts.ScriptElementKind.memberVariableElement]: "property",
  [ts.ScriptElementKind.memberGetAccessorElement]: "property",
  [ts.ScriptElementKind.memberSetAccessorElement]: "property",
  [ts.ScriptElementKind.variableElement]: "variable",
  [ts.ScriptElementKind.localVariableElement]: "variable",
  [ts.ScriptElementKind.letElement]: "variable",
  [ts.ScriptElementKind.constElement]: "constant",
  [ts.ScriptElementKind.parameterElement]: "variable",
  [ts.ScriptElementKind.classElement]: "class",
  [ts.ScriptElementKind.interfaceElement]: "interface",
  [ts.ScriptElementKind.typeElement]: "type",
  [ts.ScriptElementKind.enumElement]: "enum",
  [ts.ScriptElementKind.enumMemberElement]: "enum",
  [ts.ScriptElementKind.moduleElement]: "namespace",
  [ts.ScriptElementKind.keyword]: "keyword",
  [ts.ScriptElementKind.string]: "text",
};

function completions(environment: VirtualTypeScriptEnvironment, pos: number): WorkerCompletion[] {
  const result = environment.languageService.getCompletionsAtPosition(FILE, pos, {
    includeCompletionsWithInsertText: true,
    includeCompletionsForModuleExports: false,
  });
  if (!result) return [];
  return result.entries
    .filter((entry) => !entry.name.startsWith("__"))
    .map((entry) => ({
      label: entry.name,
      type: KINDS[entry.kind] ?? "text",
      apply: entry.insertText,
      boost: Math.max(-99, 50 - Number.parseInt(entry.sortText, 10)),
    }));
}

function details(environment: VirtualTypeScriptEnvironment, pos: number, name: string) {
  const entry = environment.languageService.getCompletionEntryDetails(
    FILE,
    pos,
    name,
    {},
    undefined,
    undefined,
    undefined,
  );
  if (!entry) return null;
  return {
    signature: ts.displayPartsToString(entry.displayParts),
    documentation: ts.displayPartsToString(entry.documentation),
  };
}

function quickInfo(environment: VirtualTypeScriptEnvironment, pos: number) {
  const info = environment.languageService.getQuickInfoAtPosition(FILE, pos);
  if (!info) return null;
  return {
    from: info.textSpan.start,
    to: info.textSpan.start + info.textSpan.length,
    signature: ts.displayPartsToString(info.displayParts),
    documentation: ts.displayPartsToString(info.documentation),
  };
}

function diagnostics(environment: VirtualTypeScriptEnvironment): WorkerDiagnostic[] {
  const service = environment.languageService;
  return [...service.getSyntacticDiagnostics(FILE), ...service.getSemanticDiagnostics(FILE)].map((d) => ({
    from: d.start ?? 0,
    to: (d.start ?? 0) + (d.length ?? 0),
    severity:
      d.category === ts.DiagnosticCategory.Error
        ? "error"
        : d.category === ts.DiagnosticCategory.Warning
          ? "warning"
          : "info",
    message: ts.flattenDiagnosticMessageText(d.messageText, "\n"),
  }));
}

async function handle(request: Request): Promise<Response["result"]> {
  const environment = await loadEnvironment(request.style);
  sync(environment, request.text);
  switch (request.kind) {
    case "completions":
      return completions(environment, request.pos);
    case "details":
      return details(environment, request.pos, request.name);
    case "quickInfo":
      return quickInfo(environment, request.pos);
    case "diagnostics":
      return diagnostics(environment);
  }
}

self.addEventListener("message", (event: MessageEvent<Request>) => {
  const request = event.data;
  handle(request).then(
    (result) => self.postMessage({ id: request.id, result } satisfies Response),
    (error: unknown) => self.postMessage({ id: request.id, error: String(error) } satisfies Response),
  );
});
