import type { Run, RunContext } from "#/components/app/run/types";
import { artifactKind } from "#/lib/runs";

/** Whether a run kept the log the network, console and frames come from. */
export const hasLog = (run: Run) => run.artifacts.some((a) => a.name === "detail.json.gz");

/**
 * One kind of thing a run's evidence holds. A run's parts are in tab order:
 * the first is its Result (or Steps) tab, every other one a tab of its own,
 * so no panel stacks headed sections.
 */
export type Part =
  | "steps"
  | "screenshot"
  | "assertions"
  | "request"
  | "response"
  | "timing"
  | "connection"
  | "answer"
  | "certificate"
  | "requests"
  | "ping"
  | "pings"
  | "vitals"
  | "insights"
  | "audit"
  | "lighthouse"
  | "heap"
  | "mcp"
  | "llm"
  | "webmcp"
  | "quality"
  | "tests"
  | "metrics";

export const PART_LABEL: Record<Part, string> = {
  steps: "Steps",
  screenshot: "Screenshot",
  assertions: "Assertions",
  request: "Request",
  response: "Response",
  timing: "Timing",
  connection: "Connection",
  answer: "Answer",
  certificate: "Certificate",
  requests: "Requests",
  ping: "Ping",
  pings: "Pings",
  vitals: "Vitals",
  insights: "Insights",
  audit: "Audit",
  lighthouse: "Audit",
  heap: "Heap",
  mcp: "MCP",
  llm: "LLM",
  webmcp: "WebMCP",
  quality: "Page quality",
  tests: "Tests",
  metrics: "Metrics",
};

/** Whether the run still holds an artifact of this kind; an expired one is listed, never shown. */
function shown(run: Run, kind: string): boolean {
  const now = Date.now();
  return run.artifacts.some((a) => artifactKind(a) === kind && (!a.expiresAt || new Date(a.expiresAt).getTime() > now));
}

/** The parts this run has, in tab order. */
export function runParts(run: Run, context: RunContext): Part[] {
  const d = run.detail;
  const has = (part: Part, present: unknown): Part[] => (present ? [part] : []);
  const asserted = has("assertions", (d.assertions?.length ?? 0) > 0);
  switch (run.checkKind) {
    case "browser":
      return [
        ...((d.steps?.length ?? 0) > 0 ? (["steps"] as Part[]) : has("screenshot", shown(run, "screenshot"))),
        ...has("metrics", (d.metrics?.length ?? 0) > 0 || (d.notes?.length ?? 0) > 0),
      ];
    case "http":
      return [
        ...asserted,
        ...(d.exchange ? (["request"] as Part[]) : has("response", d.response)),
        ...has("timing", d.exchange),
      ];
    case "tcp":
      return [...asserted, ...has("connection", d.tcp), ...has("timing", d.timings)];
    case "dns":
      return [...asserted, ...has("answer", d.dns)];
    case "ssl":
      return [...asserted, ...has("certificate", d.certificate)];
    case "multistep":
      return has("requests", (d.apiSteps?.length ?? 0) > 0);
    case "heartbeat":
      return [...has("ping", d.ping), ...has("pings", context.recent.length > 0)];
    case "performance":
      return [...has("vitals", d.webVitals), ...has("insights", (d.insights?.length ?? 0) > 0)];
    case "accessibility":
      return [
        ...has("audit", d.accessibility),
        ...has("quality", d.accessibility?.pageQuality),
        ...has("screenshot", shown(run, "screenshot")),
      ];
    case "audit":
      return [...has("lighthouse", d.audit), ...has("screenshot", shown(run, "screenshot"))];
    case "heap":
      return [...has("heap", d.heap), ...has("screenshot", shown(run, "screenshot"))];
    case "mcp":
      return [...has("mcp", d.mcp), ...asserted];
    case "llm":
      return d.llm ? ["llm"] : asserted;
    case "webmcp":
      return [...has("webmcp", d.webmcp), ...has("screenshot", shown(run, "screenshot"))];
    default:
      return has("tests", (d.tests?.length ?? 0) > 0);
  }
}
