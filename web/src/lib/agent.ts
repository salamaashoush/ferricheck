import type { Schemas } from "#/api/client";

type Run = Schemas["AgentRun"];

/** Millionths of a dollar as dollars and cents, to the tenth of a cent under a dollar. */
export function usd(micros: number): string {
  const dollars = micros / 1_000_000;
  return dollars < 1 && dollars > 0 ? `$${dollars.toFixed(3)}` : `$${dollars.toFixed(2)}`;
}

export const OVER = new Set(["succeeded", "failed", "stopped", "cancelled"]);

export const isOver = (run: Run): boolean => OVER.has(run.status);

export type TaskVerdict = "pass" | "fail" | "needs_human";

export type TaskResultPayload = {
  verdict?: TaskVerdict;
  data?: unknown;
  summary?: string;
};

export const isTaskRun = (run: Run): boolean => run.kind === "task";

export function parseTaskResult(run: Run): TaskResultPayload | null {
  if (!isTaskRun(run) || !run.result || typeof run.result !== "object" || Array.isArray(run.result)) return null;
  const raw = run.result as Record<string, unknown>;
  const verdict =
    raw.verdict === "pass" || raw.verdict === "fail" || raw.verdict === "needs_human" ? raw.verdict : undefined;
  const hasData = "data" in raw && raw.data !== undefined && raw.data !== null;
  const summary = typeof raw.summary === "string" ? raw.summary : undefined;
  if (!verdict && !hasData && !summary) return null;
  return { verdict, data: hasData ? raw.data : undefined, summary };
}

/** Why a run that is over stopped, as a sentence's start. */
export const STOPPED: Record<string, string> = {
  completed: "Finished",
  failed: "Task verdict: fail",
  needs_human: "Task needs a person",
  impossible: "The goal cannot be checked on this site",
  incomplete: "The agent stopped without a passing check",
  turns: "Stopped at its turn budget",
  minutes: "Stopped at its time budget",
  dollars: "Stopped at its cost budget",
  allowance: "Stopped at the plan's agent credit",
  cancelled: "Cancelled",
  refused: "The model declined to go on",
  error: "Stopped on an error",
};

export const AUTONOMY: Record<Schemas["AgentAutonomy"], { label: string; description: string }> = {
  suggest: {
    label: "Suggest",
    description: "The agent posts its findings and proposes actions; a person approves each.",
  },
  checks: {
    label: "Repair checks",
    description: "The agent may also repair and re-run checks on its own.",
  },
  full: {
    label: "Full",
    description: "The agent may also update incidents and publish to status pages on its own.",
  },
};

/** What a tool call does, in words for the transcript. */
export function callTitle(tool: string, input: Record<string, unknown> | null | undefined): string {
  const text = (key: string) => (typeof input?.[key] === "string" ? (input[key] as string) : "");
  switch (tool) {
    case "browser_navigate":
      return `Opened ${text("url")}`;
    case "browser_snapshot":
      return "Read the page";
    case "browser_run_script":
      return "Acted on the page";
    case "browser_search_page":
      return `Searched the page for "${text("pattern")}"`;
    case "browser_page":
      return `Tabs: ${text("action")}`;
    case "fill_secret":
      return `Had the runner type ${text("name")}`;
    case "test_check":
      return "Tested a check";
    case "wait_for_job":
    case "get_job":
      return "Waited for the test";
    case "create_check":
      return "Proposed the check";
    case "update_check":
      return "Changed the check";
    case "report_findings":
      return "Reported findings";
    case "finish":
      return "Finished";
    case "request_human":
      return "Asked a person for help";
    default:
      return tool.replaceAll("_", " ");
  }
}
