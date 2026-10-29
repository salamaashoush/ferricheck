/** Which globals the script sees: a test file's, or a plain script's. */
export type ScriptStyle = "test" | "script";

export type Request = { id: number; text: string; style: ScriptStyle } & (
  | { kind: "completions"; pos: number }
  | { kind: "details"; pos: number; name: string }
  | { kind: "quickInfo"; pos: number }
  | { kind: "diagnostics" }
);

export type WorkerCompletion = { label: string; type: string; apply?: string; boost: number };

export type WorkerDiagnostic = {
  from: number;
  to: number;
  severity: "error" | "warning" | "info";
  message: string;
};

export type Details = { signature: string; documentation: string };

export type QuickInfo = Details & { from: number; to: number };

export type Response = {
  id: number;
  result?: WorkerCompletion[] | Details | QuickInfo | WorkerDiagnostic[] | null;
  error?: string;
};
