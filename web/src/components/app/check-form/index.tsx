import { Link } from "@tanstack/react-router";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { useStore } from "@tanstack/react-form";
import type { Extension } from "@codemirror/state";
import { GitCompare, Play } from "lucide-react";
import { Fragment, isValidElement, useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { ReactNode } from "react";
import { cn } from "cn";
import { ApiError, sentence } from "#/api/client";
import type { Schemas } from "#/api/client";
import {
  environmentsQuery,
  projectVariablesQuery,
  projectLocationsQuery,
  tunnelsQuery,
  usageQuery,
} from "#/api/queries";
import { CodeDiff } from "#/components/app/code/code-diff";
import { gherkinExtension } from "#/components/app/code/gherkin";
import { typescriptIntelligence } from "#/components/app/code/ts/typescript";
import { BrowserFields, CaptureFields } from "#/components/app/check-form/browser-fields";
import type { CaptureKind } from "#/components/app/check-form/browser-fields";
import { VisualFields } from "#/components/app/check-form/visual-fields";
import { HttpFields } from "#/components/app/check-form/http-fields";
import { MultistepFields } from "#/components/app/check-form/multistep-fields";
import { DnsFields, SslFields, TcpFields } from "#/components/app/check-form/network-fields";
import { PerformanceFields } from "#/components/app/check-form/performance-fields";
import { AccessibilityFields } from "#/components/app/check-form/accessibility-fields";
import { AuditFields } from "#/components/app/check-form/audit-fields";
import { HeapFields } from "#/components/app/check-form/heap-fields";
import { McpFields } from "#/components/app/check-form/mcp-fields";
import { LlmFields } from "#/components/app/check-form/llm-fields";
import { WebmcpFields } from "#/components/app/check-form/webmcp-fields";
import { Errors, HeaderRows, INTERVALS } from "#/components/app/check-form/shared";
import { TestPanel } from "#/components/app/check-form/test-panel";
import type { TestStatus } from "#/components/app/check-form/test-panel";
import { SectionIndex } from "#/components/app/section-index";
import {
  canTunnel,
  formField,
  inputFrom,
  labelsOf,
  validateJsonObject,
  validateJsonSchema,
} from "#/components/app/check-form/values";
import type { BrowserName, CaptureMode, CheckValues, ScriptStyle } from "#/components/app/check-form/values";
import {
  FormSection,
  clearServerErrors,
  placeError,
  retireServerError,
  sectionErrorCount,
  showServerError,
  useAppForm,
} from "#/components/app/form";
import type { CollapsibleSummary } from "#/components/app/form";
import { Modal } from "#/components/app/dialog";
import { ActionBar, LeaveGuard } from "#/components/app/form-page";
import { InlineAlert } from "#/components/app/inline-alert";
import { LocationHint, LocationStatus, locationGroups } from "#/components/app/locations";
import { SEVERITIES, kindLabel } from "#/components/app/status";
import { SegmentedControl } from "#/components/app/toolbar";
import type { CheckKind } from "#/components/app/status";
import { Button } from "#/components/ui/button";
import { Checkbox } from "#/components/ui/checkbox";
import { Field, FieldDescription, FieldGroup, FieldLabel, FieldLegend, FieldSet } from "#/components/ui/field";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Spinner } from "#/components/ui/spinner";

export { defaults, fromCheck } from "#/components/app/check-form/values";
export type { CheckValues } from "#/components/app/check-form/values";

const SCRIPT_INTELLIGENCE: Record<ScriptStyle, Extension> = {
  test: typescriptIntelligence("test"),
  script: typescriptIntelligence("script"),
  bdd: gherkinExtension(),
};

const TARGET: Record<CheckKind, { title: string; description: string }> = {
  http: { title: "Request", description: "The request to send, and what the response must satisfy." },
  tcp: { title: "Connection", description: "The host and port to connect to, what to send, and what must come back." },
  browser: { title: "Journey", description: "A browser test that passes when the journey works." },
  performance: { title: "Page", description: "The page to load, and the Web Vitals budgets it must meet." },
  heartbeat: { title: "Heartbeat", description: "How often your job pings, and how late it may be." },
  dns: { title: "Query", description: "The name to resolve, and what the answer must contain." },
  ssl: { title: "Certificate", description: "The server to connect to, and what its certificate must satisfy." },
  multistep: { title: "Requests", description: "API calls in order, each able to use values earlier ones returned." },
  accessibility: {
    title: "Page",
    description: "The page to audit with axe-core, the standards it must meet, and how many violations it may have.",
  },
  audit: {
    title: "Audit",
    description: "Unified Lighthouse performance, accessibility, SEO, best-practices, and security header audit.",
  },
  heap: {
    title: "Heap leak",
    description: "Run an interaction loop and detect V8 retained memory or detached DOM leaks against budgets.",
  },
  mcp: {
    title: "MCP server",
    description: "Verify Streamable-HTTP MCP handshakes, RFC 9728 OAuth discovery, tool schema drift, and tool calls.",
  },
  llm: {
    title: "LLM endpoint",
    description: "Measure streaming TTFT, tokens/sec, stall detection, JSON Schema validity, and output assertions.",
  },
  webmcp: {
    title: "WebMCP site",
    description: "Verify WebMCP tools, readOnly/consequential annotations, and input schema contracts in Chromium.",
  },
};

const NO_ENVIRONMENT = "none";
const NO_TUNNEL = "none";

const BROWSER_LABELS: Record<BrowserName, string> = {
  chromium: "Chromium",
  firefox: "Firefox",
  webkit: "WebKit",
  lightpanda: "Lightpanda",
};

const STYLE_LABELS: Record<ScriptStyle, string> = {
  script: "Plain script",
  test: "Test file",
  bdd: "Gherkin",
};

const CAPTURE_LABELS: Record<CaptureMode, string> = {
  always: "Every run",
  on_failure: "Failed runs",
  on_retry: "Retries",
  never: "Never",
};

const DETAILS_FIELDS = ["name", "environmentId", "tags", "enabled"] as const;

const TARGET_FIELDS: Record<CheckKind, readonly string[]> = {
  http: ["http"],
  tcp: ["tcp"],
  browser: [
    "browser.script",
    "browser.style",
    "browser.browsers",
    "browser.context",
    "browser.tls",
    "browser.traceHosts",
    "browser.metricBudgets",
  ],
  performance: ["performance.url", "performance.device", "performance.budgets"],
  accessibility: [
    "accessibility.url",
    "accessibility.device",
    "accessibility.viewportWidth",
    "accessibility.viewportHeight",
    "accessibility.tags",
    "accessibility.ignoreRules",
    "accessibility.maxViolations",
    "accessibility.pageQuality",
    "accessibility.minSeo",
    "accessibility.minBestPractices",
  ],
  dns: ["dns"],
  ssl: ["ssl"],
  multistep: ["multistep"],
  heartbeat: ["heartbeat"],
  audit: [
    "audit.url",
    "audit.preset",
    "audit.categories",
    "audit.includeCoverage",
    "audit.includeSelectorStats",
    "audit.budgets",
    "audit.device",
    "audit.viewportWidth",
    "audit.viewportHeight",
    "audit.extraHeaders",
  ],
  heap: [
    "heap.url",
    "heap.setupScript",
    "heap.actionScript",
    "heap.iterations",
    "heap.budgets",
    "heap.device",
    "heap.viewportWidth",
    "heap.viewportHeight",
  ],
  mcp: ["mcp"],
  llm: ["llm"],
  webmcp: [
    "webmcp.url",
    "webmcp.allFrames",
    "webmcp.expectedTools",
    "webmcp.forbidUnlistedTools",
    "webmcp.toolCalls",
    "webmcp.setupScript",
  ],
};

const SCHEDULE_FIELDS = [
  "locations",
  "runnerLabels",
  "runStrategy",
  "intervalSeconds",
  "timeoutMs",
  "degradedMs",
  "tunnelId",
] as const;

const ALERTING_FIELDS = [
  "retries",
  "retryDelaySeconds",
  "retryBackoff",
  "retryElsewhere",
  "failureThreshold",
  "locationQuorum",
  "recoveryThreshold",
  "severity",
] as const;

function variableName(text: string) {
  return text.toUpperCase().replace(/[^A-Z0-9_]/g, "_");
}

function formatSeconds(seconds: number): string {
  if (seconds > 0 && seconds % 86_400 === 0) return `${seconds / 86_400}d`;
  if (seconds > 0 && seconds % 3600 === 0) return `${seconds / 3600}h`;
  if (seconds > 0 && seconds % 60 === 0) return `${seconds / 60}m`;
  return `${seconds}s`;
}

function cleanUrl(url: string): string {
  const trimmed = url.trim();
  return trimmed && trimmed !== "https://" && trimmed !== "http://" ? trimmed : "No URL";
}

function targetSummary(values: CheckValues): CollapsibleSummary {
  switch (values.kind) {
    case "browser": {
      const browsers =
        values.browser.browsers.length > 0
          ? values.browser.browsers.map((b) => BROWSER_LABELS[b] ?? b).join(", ")
          : "No browser";
      const viewport =
        values.browser.context.device ||
        (values.browser.context.viewportWidth && values.browser.context.viewportHeight
          ? `${values.browser.context.viewportWidth}×${values.browser.context.viewportHeight}`
          : "Default viewport");
      return [browsers, STYLE_LABELS[values.browser.style], viewport];
    }
    case "http": {
      const count = values.http.assertions.length;
      return [
        values.http.method,
        cleanUrl(values.http.url),
        count > 0 ? `${count} ${count === 1 ? "assertion" : "assertions"}` : false,
      ];
    }
    case "multistep": {
      const count = values.multistep.steps.length;
      return [`${count} ${count === 1 ? "step" : "steps"}`];
    }
    case "performance": {
      const device = values.performance.device === "mobile" ? "Mobile" : "Desktop";
      return [cleanUrl(values.performance.url), device];
    }
    case "accessibility": {
      const viewport =
        values.accessibility.device ||
        (values.accessibility.viewportWidth && values.accessibility.viewportHeight
          ? `${values.accessibility.viewportWidth}×${values.accessibility.viewportHeight}`
          : "Default viewport");
      return [cleanUrl(values.accessibility.url), viewport];
    }
    case "dns":
      return [values.dns.recordType, values.dns.name.trim() || "No host"];
    case "tcp":
      return [values.tcp.host.trim() ? `${values.tcp.host.trim()}:${values.tcp.port}` : "No host"];
    case "ssl":
      return [values.ssl.host.trim() ? `${values.ssl.host.trim()}:${values.ssl.port}` : "No host"];
    case "heartbeat":
      return [
        `Every ${formatSeconds(values.heartbeat.periodSeconds)}`,
        `${formatSeconds(values.heartbeat.graceSeconds)} grace`,
      ];
    case "audit": {
      const preset = values.audit.preset === "desktop" ? "Desktop" : "Mobile";
      const cats =
        values.audit.categories.length > 0 ? `${values.audit.categories.length} categories` : "All 5 categories";
      return [cleanUrl(values.audit.url), preset, cats];
    }
    case "heap": {
      const iters = values.heap.iterations;
      return [cleanUrl(values.heap.url), `${iters} ${iters === 1 ? "iteration" : "iterations"}`];
    }
    case "mcp": {
      const calls = values.mcp.toolCalls.length;
      return [
        cleanUrl(values.mcp.url),
        values.mcp.oauthDiscovery ? "OAuth discovery" : false,
        calls > 0 ? `${calls} ${calls === 1 ? "tool call" : "tool calls"}` : false,
      ];
    }
    case "llm": {
      const format =
        values.llm.providerFormat === "anthropic_messages"
          ? "Anthropic"
          : values.llm.providerFormat === "custom_json"
            ? "Custom JSON"
            : "OpenAI";
      return [
        format,
        values.llm.providerFormat !== "custom_json" ? values.llm.model.trim() || "No model" : cleanUrl(values.llm.url),
        values.llm.stream ? "Streaming" : "Non-streaming",
      ];
    }
    case "webmcp": {
      const expected = values.webmcp.expectedTools.length;
      const calls = values.webmcp.toolCalls.length;
      return [
        cleanUrl(values.webmcp.url),
        values.webmcp.allFrames ? "All frames" : "Top frame",
        expected > 0 ? `${expected} expected ${expected === 1 ? "tool" : "tools"}` : false,
        calls > 0 ? `${calls} ${calls === 1 ? "call" : "calls"}` : false,
      ];
    }
  }
}

function hasCapture(kind: CheckKind): kind is CaptureKind {
  return (
    kind === "browser" ||
    kind === "performance" ||
    kind === "accessibility" ||
    kind === "audit" ||
    kind === "heap" ||
    kind === "webmcp"
  );
}

export function CheckForm({
  org,
  project,
  initial,
  submitLabel,
  onSubmit,
  onCancel,
  version,
  deployKey,
  proposal,
  recordAction,
  recordedSecrets,
  recordedSecretsCount,
}: {
  org: string;
  project: string;
  initial: CheckValues;
  submitLabel: string;
  onSubmit: (input: Schemas["CheckInput"]) => Promise<void>;
  onCancel?: () => void;
  /** Updates: the version being edited, so a newer save elsewhere is not overwritten. */
  version?: number;
  /** Set when `deploy` manages this check. */
  deployKey?: string | null;
  /** A script someone (the AI diagnosis) proposes in place of the saved one, reviewed before it applies. */
  proposal?: string;
  /** Offered beside a browser check's script: record one instead of writing it. */
  recordAction?: ReactNode;
  /** For a check made from a recording: where it reads the secrets the recording kept out of its spec. */
  recordedSecrets?: ReactNode;
  /** Optional explicit count of recorded secrets for the collapsed summary. */
  recordedSecretsCount?: number;
}) {
  const { data: locations } = useSuspenseQuery(projectLocationsQuery(org, project));
  const environments = useQuery(environmentsQuery(org, project)).data;
  const limits = useQuery(usageQuery(org)).data?.limits;
  const minInterval = (kind: CheckKind) =>
    hasCapture(kind) ? (limits?.minBrowserIntervalSeconds ?? 0) : (limits?.minIntervalSeconds ?? 0);
  const [error, setError] = useState<string>();
  const [conflict, setConflict] = useState<string>();
  const [reviewing, setReviewing] = useState(false);
  const [applied, setApplied] = useState(false);
  const saved = useRef(false);
  const runTest = useRef<(() => void) | null>(null);
  const [testing, setTesting] = useState(false);
  const [testOpen, setTestOpen] = useState(false);
  const onTestStatus = useCallback((status: TestStatus) => setTesting(status.running), []);
  const dock = useRef<HTMLElement>(null);
  const test = () => {
    runTest.current?.();
    setTestOpen(true);
    // Below `xl` the results stack under the form, so bring them into view.
    requestAnimationFrame(() => {
      if (!window.matchMedia("(min-width: 80rem)").matches) dock.current?.scrollIntoView({ behavior: "smooth" });
    });
  };
  // Callers rebuild `initial` on every render, and the form resets whenever
  // its defaults change, so a live update or any parent render would wipe
  // what the user has typed. The form starts from the values it mounted with.
  const [start] = useState(initial);
  const form = useAppForm({
    defaultValues: start,
    listeners: { onChange: retireServerError },
    onSubmit: async ({ value }) => {
      setError(undefined);
      setConflict(undefined);
      const local: [string, string][] = [];
      if (!value.name.trim()) local.push(["name", "Give the check a name."]);
      if (value.kind !== "heartbeat" && value.locations.length === 0)
        local.push(["locations", "Pick at least one location."]);
      if (value.kind === "llm") {
        const schemaErr = validateJsonSchema(value.llm.jsonSchemaText);
        if (schemaErr) local.push(["llm.jsonSchemaText", schemaErr]);
      }
      if (value.kind === "mcp") {
        const badCall = value.mcp.toolCalls.findIndex((call) => validateJsonObject(call.argumentsJson));
        const bad = badCall >= 0 ? value.mcp.toolCalls[badCall] : undefined;
        if (bad) {
          local.push(["mcp.toolCalls", `Tool call ${badCall + 1} arguments: ${validateJsonObject(bad.argumentsJson)}`]);
        }
      }
      if (value.kind === "webmcp") {
        const badCall = value.webmcp.toolCalls.findIndex((call) => validateJsonObject(call.argumentsJson));
        const bad = badCall >= 0 ? value.webmcp.toolCalls[badCall] : undefined;
        if (bad) {
          local.push([
            "webmcp.toolCalls",
            `Tool call ${badCall + 1} arguments: ${validateJsonObject(bad.argumentsJson)}`,
          ]);
        }
      }
      if (local.length > 0) {
        for (const [name, message] of local) showServerError(form, name, message);
        return;
      }
      try {
        saved.current = true;
        await onSubmit(inputFrom(value, version));
      } catch (cause) {
        saved.current = false;
        if (cause instanceof ApiError && cause.status === 409 && version !== undefined) {
          setConflict(sentence(cause.message));
          return;
        }
        setError(placeError(form, cause, (field) => formField(value.kind, field)));
      }
    },
  });

  // The plan's floors can arrive after a kind was picked; the schedule moves
  // up to them then rather than offering an interval the plan refuses.
  const values = useStore(form.store, (state) => state.values);
  const fieldMeta = useStore(form.store, (state) => state.fieldMeta);
  const submissionAttempts = useStore(form.store, (state) => state.submissionAttempts);
  const kind = values.kind;
  const floor = limits ? minInterval(kind) : 0;
  useEffect(() => {
    if (floor > 0 && form.getFieldValue("intervalSeconds") < floor) form.setFieldValue("intervalSeconds", floor);
  }, [floor, form]);

  const environmentId = values.environmentId;
  const ownNames = values.variables
    .map((row) => row.name.trim())
    .filter(Boolean)
    .join("\n");
  const dirty = useStore(form.store, (state) => state.isDirty);
  const runnerLabels = labelsOf(values).join(",");
  const projectTunnels = useQuery(tunnelsQuery(org, project)).data?.filter((tunnel) => !tunnel.ephemeral);
  const projectEnvironments = environments ?? [];
  const environmentName = projectEnvironments.find((e) => e.id === environmentId)?.name;
  // What a check in this environment reads, as the server resolves it: the
  // rows no more specific value hides.
  const readable = useQuery(projectVariablesQuery(org, project, environmentName)).data?.filter(
    (row) => !row.hiddenBy && (environmentName !== undefined || row.level !== "environment"),
  );
  const secretNames = useMemo(
    () => (readable ?? []).filter((row) => row.kind === "secret").map((row) => row.name),
    [readable],
  );
  const names = useMemo(
    () => [...new Set([...(readable ?? []).map((row) => row.name), ...(ownNames ? ownNames.split("\n") : [])])].sort(),
    [readable, ownNames],
  );
  const scriptExtensions = useMemo<Record<ScriptStyle, Extension>>(
    () => ({ ...SCRIPT_INTELLIGENCE, bdd: gherkinExtension(names, secretNames) }),
    [names, secretNames],
  );

  const hasCustomVisual =
    start.browser.visual.policy !== "alert" ||
    start.browser.visual.mask.trim().length > 0 ||
    start.browser.visual.threshold !== undefined ||
    start.browser.visual.maxDiffPercent !== undefined ||
    start.browser.visual.maxDiffPixels !== undefined;
  const hasNonDefaultAlerting =
    start.severity !== "major" ||
    start.retries !== 0 ||
    start.retryDelaySeconds !== 0 ||
    start.retryBackoff !== "fixed" ||
    start.retryElsewhere ||
    start.failureThreshold !== 1 ||
    start.recoveryThreshold !== 1 ||
    start.locationQuorum !== 1;

  const tagsCount = values.tags
    .split(",")
    .map((tag) => tag.trim())
    .filter(Boolean).length;
  const detailsSummary: CollapsibleSummary = [
    values.name.trim() || "Untitled",
    environmentName || "No environment",
    tagsCount > 0 ? `${tagsCount} ${tagsCount === 1 ? "tag" : "tags"}` : false,
    values.enabled ? "Enabled" : "Paused",
  ];
  const keptCount =
    recordedSecretsCount ??
    (isValidElement<{ secrets?: readonly unknown[] }>(recordedSecrets) && Array.isArray(recordedSecrets.props.secrets)
      ? recordedSecrets.props.secrets.length
      : undefined);
  const recordedSecretsSummary: CollapsibleSummary =
    keptCount !== undefined ? [`${keptCount} ${keptCount === 1 ? "secret" : "secrets"}`] : ["From recording"];
  const variablesSummary: CollapsibleSummary =
    values.variables.length > 0
      ? [`${values.variables.length} ${values.variables.length === 1 ? "variable" : "variables"}`]
      : ["None set"];
  const capturePolicy = hasCapture(kind) ? values[kind].capture : values.accessibility.capture;
  const captureLabel = (mode: CaptureMode | undefined) => (mode ? (CAPTURE_LABELS[mode] ?? mode) : undefined);
  const evidenceSummary: CollapsibleSummary =
    kind === "browser"
      ? [
          capturePolicy.trace && `Trace: ${captureLabel(capturePolicy.trace)}`,
          capturePolicy.video && `Video: ${captureLabel(capturePolicy.video)}`,
          capturePolicy.screenshot && `Screenshot: ${captureLabel(capturePolicy.screenshot)}`,
          capturePolicy.har && `HAR: ${captureLabel(capturePolicy.har)}`,
        ]
      : [capturePolicy.trace && `Trace: ${captureLabel(capturePolicy.trace)}`];
  const visualMaskCount = values.browser.visual.mask
    .split("\n")
    .map((line) => line.trim())
    .filter(Boolean).length;
  const visualSummary: CollapsibleSummary = [
    values.browser.visual.policy === "record" ? "Record for review" : "Fail run",
    visualMaskCount > 0 ? `${visualMaskCount} ${visualMaskCount === 1 ? "mask" : "masks"}` : false,
    values.browser.visual.maxDiffPercent != null ? `≤${values.browser.visual.maxDiffPercent}%` : false,
    values.browser.visual.maxDiffPixels != null ? `≤${values.browser.visual.maxDiffPixels} px` : false,
    values.browser.visual.threshold != null ? `Tolerance ${values.browser.visual.threshold}` : false,
  ];
  const locCount = values.locations.length;
  const intervalLabel =
    INTERVALS.find(([seconds]) => seconds === values.intervalSeconds)?.[1] ?? formatSeconds(values.intervalSeconds);
  const tunnelName =
    canTunnel(kind) && values.tunnelId ? projectTunnels?.find((t) => t.id === values.tunnelId)?.name : undefined;
  const scheduleSummary: CollapsibleSummary = [
    `${locCount} ${locCount === 1 ? "location" : "locations"}`,
    intervalLabel,
    `${Math.round(values.timeoutMs / 1000)}s timeout`,
    tunnelName ? `Tunnel: ${tunnelName}` : false,
  ];
  const severityLabel = SEVERITIES.find((s) => s.value === values.severity)?.label ?? values.severity;
  const alertingSummary: CollapsibleSummary = [
    severityLabel,
    values.retries > 0 ? `${values.retries} ${values.retries === 1 ? "retry" : "retries"}` : "No retries",
    `${values.failureThreshold} fail / ${values.recoveryThreshold} pass`,
  ];

  const sections = [
    { id: "details", label: "Details" },
    { id: "target", label: TARGET[kind].title },
    ...(recordedSecrets ? [{ id: "recorded-secrets", label: "Recorded secrets" }] : []),
    ...(kind !== "heartbeat" ? [{ id: "variables", label: "Variables" }] : []),
    ...(hasCapture(kind) ? [{ id: "evidence", label: "Evidence" }] : []),
    ...(kind === "browser" ? [{ id: "visual", label: "Visual comparisons" }] : []),
    ...(kind !== "heartbeat" ? [{ id: "schedule", label: "Schedule" }] : []),
    { id: "alerting", label: "Alerting" },
  ];
  // Code needs the width; fields read best at a measure. The results dock
  // beside either once a test runs, and the index gives way to them.

  return (
    <form
      method="post"
      noValidate
      className={cn(
        "grid grid-cols-1 gap-x-10 gap-y-8",
        testOpen
          ? "xl:grid-cols-[minmax(0,1fr)_400px] 2xl:grid-cols-[minmax(0,1fr)_460px]"
          : "xl:grid-cols-[180px_minmax(0,1fr)]",
      )}
      onSubmit={(event) => {
        event.preventDefault();
        clearServerErrors(form);
        void form.handleSubmit();
      }}
    >
      {!testOpen && <SectionIndex sections={sections} />}
      <div className="min-w-0">
        {deployKey && (
          <InlineAlert tone="warn" title="Managed by deploy" className="mb-6">
            This check is defined in code as <code className="font-mono">{deployKey}</code>. The next deploy replaces
            anything changed here, so change it in code instead.
          </InlineAlert>
        )}
        {proposal && !applied && (
          <InlineAlert tone="info" title="The AI proposed a repair" className="mb-6">
            <p>Nothing changes until you apply it. Review what it would change in the script first.</p>
            <Button type="button" variant="outline" size="sm" className="mt-2" onClick={() => setReviewing(true)}>
              <GitCompare /> Review the change
            </Button>
          </InlineAlert>
        )}
        {proposal && applied && (
          <InlineAlert tone="info" title="Repair applied to the script" className="mb-6">
            Run a test to see it work, then save. Leaving without saving keeps the old script.
          </InlineAlert>
        )}
        {conflict && (
          <InlineAlert tone="warn" title="Someone else saved this check" className="mb-6">
            {conflict}
          </InlineAlert>
        )}

        <FormSection
          id="details"
          title="Details"
          description="What to call it, and where its values come from."
          collapsible
          defaultOpen
          summary={detailsSummary}
          invalid={sectionErrorCount(fieldMeta, DETAILS_FIELDS)}
          expandSignal={submissionAttempts}
        >
          <FieldGroup>
            <form.AppField name="name">
              {(field) => <field.TextField label="Name" placeholder="Checkout API" />}
            </form.AppField>
            <div className="grid gap-4 @xl:grid-cols-2">
              <form.Field name="environmentId">
                {(field) => (
                  <Field>
                    <FieldLabel>Environment</FieldLabel>
                    <Select
                      value={field.state.value || NO_ENVIRONMENT}
                      onValueChange={(value) => field.handleChange(value === NO_ENVIRONMENT ? "" : value)}
                    >
                      <SelectTrigger aria-label="Environment" aria-invalid={field.state.meta.errors.length > 0}>
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        <SelectItem value={NO_ENVIRONMENT}>None</SelectItem>
                        {projectEnvironments.map((environment) => (
                          <SelectItem key={environment.id} value={environment.id}>
                            {environment.name}
                          </SelectItem>
                        ))}
                      </SelectContent>
                    </Select>
                    {field.state.meta.errors.length > 0 ? (
                      <Errors meta={field.state.meta} />
                    ) : (
                      <FieldDescription>
                        {projectEnvironments.length > 0
                          ? "Its values override the project's."
                          : "The project has none yet."}
                      </FieldDescription>
                    )}
                  </Field>
                )}
              </form.Field>
            </div>
            <form.AppField name="tags">
              {(field) => (
                <field.TextField
                  label="Tags"
                  placeholder="prod, checkout"
                  description="Comma separated. Maintenance windows, alert routes and CI runs can select checks by tag."
                />
              )}
            </form.AppField>
            <form.AppField name="enabled">
              {(field) => (
                <field.SwitchField label="Enabled" description="A paused check keeps its history but does not run." />
              )}
            </form.AppField>
          </FieldGroup>
        </FormSection>

        <FormSection
          id="target"
          title={TARGET[kind].title}
          description={TARGET[kind].description}
          collapsible
          defaultOpen
          summary={targetSummary(values)}
          invalid={sectionErrorCount(fieldMeta, TARGET_FIELDS[kind])}
          expandSignal={submissionAttempts}
        >
          {kind === "http" && <HttpFields form={form} variables={names} secretNames={secretNames} />}
          {kind === "tcp" && <TcpFields form={form} />}
          {kind === "browser" && (
            <BrowserFields
              form={form}
              org={org}
              project={project}
              variables={names}
              secretNames={secretNames}
              scriptExtensions={scriptExtensions}
              onRun={test}
              record={recordAction}
            />
          )}
          {kind === "performance" && <PerformanceFields form={form} />}
          {kind === "accessibility" && <AccessibilityFields form={form} />}
          {kind === "audit" && <AuditFields form={form} />}
          {kind === "heap" && <HeapFields form={form} variables={names} secretNames={secretNames} />}
          {kind === "mcp" && <McpFields form={form} variables={names} secretNames={secretNames} />}
          {kind === "llm" && <LlmFields form={form} variables={names} secretNames={secretNames} />}
          {kind === "webmcp" && <WebmcpFields form={form} variables={names} secretNames={secretNames} />}
          {kind === "dns" && <DnsFields form={form} />}
          {kind === "ssl" && <SslFields form={form} secretNames={secretNames} />}
          {kind === "multistep" && <MultistepFields form={form} variables={names} secretNames={secretNames} />}
          {kind === "heartbeat" && (
            <div className="grid gap-4 @xl:grid-cols-2">
              <form.AppField name="heartbeat.periodSeconds">
                {(field) => (
                  <field.NumberField label="Expected every" unit="s" min={30} description="How often your job pings." />
                )}
              </form.AppField>
              <form.AppField name="heartbeat.graceSeconds">
                {(field) => (
                  <field.NumberField
                    label="Grace"
                    unit="s"
                    min={0}
                    description="Lateness to tolerate before failing."
                  />
                )}
              </form.AppField>
            </div>
          )}
        </FormSection>

        {recordedSecrets && (
          <FormSection
            id="recorded-secrets"
            title="Recorded secrets"
            description="The recording kept these out of its spec, so the script reads them from process.env. Choose where the check finds each."
            collapsible
            defaultOpen
            summary={recordedSecretsSummary}
            invalid={false}
            expandSignal={submissionAttempts}
          >
            {recordedSecrets}
          </FormSection>
        )}
        {kind !== "heartbeat" && (
          <FormSection
            id="variables"
            title="Variables"
            description="Values for this check alone, over its environment's, project's and organization's. Shown in clear, so keep credentials in secrets."
            collapsible
            defaultOpen={start.variables.length > 0}
            summary={variablesSummary}
            invalid={sectionErrorCount(fieldMeta, ["variables"])}
            expandSignal={submissionAttempts}
          >
            <form.Field name="variables">
              {(field) => (
                <div className="flex flex-col gap-2">
                  <HeaderRows
                    label="Variable"
                    headers={field.state.value}
                    onChange={field.handleChange}
                    namePlaceholder="BASE_URL"
                    valuePlaceholder="https://staging.example.com"
                    nameOf={variableName}
                  />
                  <Errors meta={field.state.meta} />
                </div>
              )}
            </form.Field>
          </FormSection>
        )}
        {hasCapture(kind) && (
          <FormSection
            id="evidence"
            title="Evidence"
            description={
              kind === "browser"
                ? "What a run keeps beyond its result, to see what the page did."
                : "What a run keeps beyond its result. Failures always keep a screenshot."
            }
            collapsible
            defaultOpen
            summary={evidenceSummary}
            invalid={sectionErrorCount(fieldMeta, [`${kind}.capture`])}
            expandSignal={submissionAttempts}
          >
            <CaptureFields form={form} kind={kind} />
          </FormSection>
        )}
        {kind === "browser" && (
          <FormSection
            id="visual"
            title="Visual comparisons"
            description="How the script's toHaveScreenshot calls are judged. The first screenshot becomes the baseline, and later changes wait in the check's visual review."
            collapsible
            defaultOpen={hasCustomVisual}
            summary={visualSummary}
            invalid={sectionErrorCount(fieldMeta, ["browser.visual"])}
            expandSignal={submissionAttempts}
          >
            <VisualFields form={form} />
          </FormSection>
        )}

        {kind !== "heartbeat" && (
          <FormSection
            id="schedule"
            title="Schedule"
            description="Where it runs, how often, and how long a run may take."
            collapsible
            defaultOpen
            summary={scheduleSummary}
            invalid={sectionErrorCount(fieldMeta, SCHEDULE_FIELDS)}
            expandSignal={submissionAttempts}
          >
            <FieldGroup>
              <form.Field name="locations">
                {(field) => (
                  <FieldSet>
                    <FieldLegend variant="label">Locations</FieldLegend>
                    <div className="flex flex-col divide-y overflow-clip rounded-md border">
                      {locationGroups(locations).map((group) => (
                        <Fragment key={group.label}>
                          {group.label && (
                            <div className="flex h-9 items-center bg-sunken px-3 type-label text-muted-foreground">
                              {group.label}
                            </div>
                          )}
                          {group.locations.map((location) => (
                            <label
                              key={location.id}
                              htmlFor={`loc-${location.id}`}
                              className="flex h-11 cursor-pointer items-center gap-3 px-3 hover:bg-muted/50"
                            >
                              <Checkbox
                                id={`loc-${location.id}`}
                                checked={field.state.value.includes(location.id)}
                                onCheckedChange={(checked) =>
                                  field.handleChange(
                                    checked
                                      ? [...field.state.value, location.id]
                                      : field.state.value.filter((id) => id !== location.id),
                                  )
                                }
                              />
                              <span className="min-w-0 flex-1 truncate font-medium">{location.name}</span>
                              {location.region && (
                                <span className="hidden shrink-0 type-meta text-muted-foreground sm:inline">
                                  {location.region}
                                </span>
                              )}
                              <span className="w-36 shrink-0 text-right type-meta">
                                <LocationStatus location={location} />
                              </span>
                            </label>
                          ))}
                        </Fragment>
                      ))}
                    </div>
                    <LocationHint
                      locations={locations.filter((l) => field.state.value.includes(l.id))}
                      labels={runnerLabels ? runnerLabels.split(",") : []}
                    />
                    <Errors meta={field.state.meta} />
                  </FieldSet>
                )}
              </form.Field>
              <form.AppField name="runnerLabels">
                {(field) => (
                  <field.TextField
                    label="Runner labels"
                    placeholder="subnet:a, gpu"
                    description="Comma separated. Only runners carrying every label take its runs, such as those inside one network."
                  />
                )}
              </form.AppField>
              <form.Subscribe selector={(state) => state.values.locations.length}>
                {(count) =>
                  count > 1 && (
                    <form.Field name="runStrategy">
                      {(field) => (
                        <Field>
                          <FieldLabel>Each interval</FieldLabel>
                          <SegmentedControl
                            label="Each interval"
                            value={field.state.value}
                            onChange={field.handleChange}
                            items={[
                              { value: "parallel", label: "Run from every location" },
                              { value: "round_robin", label: "Run from one location, in turn" },
                            ]}
                          />
                          <FieldDescription>
                            {field.state.value === "round_robin"
                              ? `Each location runs every ${count} intervals, so the check costs one run per interval.`
                              : `${count} runs per interval, one from each location.`}
                          </FieldDescription>
                        </Field>
                      )}
                    </form.Field>
                  )
                }
              </form.Subscribe>
              <div className="grid gap-4 @xl:grid-cols-3">
                <form.Field name="intervalSeconds">
                  {(field) => (
                    <Field>
                      <FieldLabel>Run every</FieldLabel>
                      <Select value={String(field.state.value)} onValueChange={(v) => field.handleChange(Number(v))}>
                        <SelectTrigger aria-label="Run every" aria-invalid={field.state.meta.errors.length > 0}>
                          <SelectValue />
                        </SelectTrigger>
                        <SelectContent>
                          {INTERVALS.filter(([seconds]) => seconds >= minInterval(kind)).map(([seconds, label]) => (
                            <SelectItem key={seconds} value={String(seconds)}>
                              {label}
                            </SelectItem>
                          ))}
                        </SelectContent>
                      </Select>
                      {field.state.meta.errors.length > 0 ? (
                        <Errors meta={field.state.meta} />
                      ) : (
                        <FieldDescription>From each location.</FieldDescription>
                      )}
                    </Field>
                  )}
                </form.Field>
                <form.AppField name="timeoutMs">
                  {(field) => (
                    <field.NumberField
                      label="Timeout"
                      unit="ms"
                      min={1000}
                      max={300000}
                      step={1000}
                      description="Longer runs fail."
                    />
                  )}
                </form.AppField>
                <form.AppField name="degradedMs">
                  {(field) => (
                    <field.NumberField
                      label="Degraded above"
                      unit="ms"
                      min={1}
                      placeholder="Off"
                      description="Slower runs pass, degraded."
                    />
                  )}
                </form.AppField>
              </div>
              <form.Field name="tunnelId">
                {(field) => (
                  <Field>
                    <FieldLabel>Tunnel</FieldLabel>
                    <Select
                      value={(canTunnel(kind) && field.state.value) || NO_TUNNEL}
                      onValueChange={(value) => field.handleChange(value === NO_TUNNEL ? "" : value)}
                      disabled={!canTunnel(kind)}
                    >
                      <SelectTrigger aria-label="Tunnel" aria-invalid={field.state.meta.errors.length > 0}>
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        <SelectItem value={NO_TUNNEL}>None, straight from the locations</SelectItem>
                        {(projectTunnels ?? []).map((tunnel) => (
                          <SelectItem key={tunnel.id} value={tunnel.id}>
                            {tunnel.name}
                            {tunnel.agentsOnline === 0 && " (no agent connected)"}
                          </SelectItem>
                        ))}
                      </SelectContent>
                    </Select>
                    {field.state.meta.errors.length > 0 ? (
                      <Errors meta={field.state.meta} />
                    ) : (
                      <FieldDescription>
                        {!canTunnel(kind) ? (
                          `A ${kindLabel(kind)} check makes no connection a tunnel could carry.`
                        ) : projectTunnels && projectTunnels.length === 0 ? (
                          <>
                            The project has no tunnels yet; add one under{" "}
                            <Link
                              to="/$org/$project/tunnels"
                              params={{ org, project }}
                              className="text-link hover:underline"
                            >
                              Tunnels
                            </Link>{" "}
                            to reach hosts only your network can.
                          </>
                        ) : (
                          "Its connections leave through an agent inside your network, to reach hosts only that network can."
                        )}
                      </FieldDescription>
                    )}
                  </Field>
                )}
              </form.Field>
            </FieldGroup>
          </FormSection>
        )}

        <FormSection
          id="alerting"
          title="Alerting"
          description="When failures open an incident, and when it resolves."
          collapsible
          defaultOpen={hasNonDefaultAlerting}
          summary={alertingSummary}
          invalid={sectionErrorCount(fieldMeta, ALERTING_FIELDS)}
          expandSignal={submissionAttempts}
        >
          <FieldGroup>
            <div className="grid gap-4 @xl:grid-cols-3">
              <form.AppField name="retries">
                {(field) => (
                  <field.NumberField label="Retries" min={0} max={3} description="Before a failure counts." />
                )}
              </form.AppField>
              <form.Subscribe selector={(state) => state.values.retries}>
                {(retries) => (
                  <>
                    <form.AppField name="retryDelaySeconds">
                      {(field) => (
                        <field.NumberField
                          label="Wait before retrying"
                          unit="s"
                          min={0}
                          max={600}
                          disabled={retries === 0}
                          description="Time for a blip to clear."
                        />
                      )}
                    </form.AppField>
                    <form.Field name="retryBackoff">
                      {(field) => (
                        <Field>
                          <FieldLabel>Each retry waits</FieldLabel>
                          <Select
                            value={field.state.value}
                            onValueChange={(v) => field.handleChange(v as CheckValues["retryBackoff"])}
                            disabled={retries < 2}
                          >
                            <SelectTrigger aria-label="Each retry waits">
                              <SelectValue />
                            </SelectTrigger>
                            <SelectContent>
                              <SelectItem value="fixed">The same</SelectItem>
                              <SelectItem value="linear">Longer each time</SelectItem>
                              <SelectItem value="exponential">Twice as long</SelectItem>
                            </SelectContent>
                          </Select>
                          <FieldDescription>With two retries or more.</FieldDescription>
                        </Field>
                      )}
                    </form.Field>
                  </>
                )}
              </form.Subscribe>
            </div>
            <form.Subscribe
              selector={(state) => [state.values.kind, state.values.retries, state.values.locations.length] as const}
            >
              {([currentKind, retries, count]) =>
                currentKind !== "heartbeat" &&
                retries > 0 &&
                count > 1 && (
                  <form.AppField name="retryElsewhere">
                    {(field) => (
                      <field.SwitchField
                        label="Retry from another location"
                        description="A failed attempt is retried from another of the check's locations with a runner online, so trouble on one location's own network does not count. The result still counts for the location that failed."
                      />
                    )}
                  </form.AppField>
                )
              }
            </form.Subscribe>
            <form.Subscribe selector={(state) => [state.values.kind, state.values.locations.length] as const}>
              {([currentKind, count]) => {
                const quorum = currentKind !== "heartbeat" && count > 1;
                return (
                  <div className={cn("grid gap-4", quorum ? "@xl:grid-cols-3" : "@xl:grid-cols-2")}>
                    <form.AppField name="failureThreshold">
                      {(field) => (
                        <field.NumberField
                          label="Open incident after"
                          min={1}
                          max={10}
                          description="Failures in a row."
                        />
                      )}
                    </form.AppField>
                    {quorum && (
                      <form.AppField name="locationQuorum">
                        {(field) => (
                          <field.NumberField
                            label="Failing at"
                            min={1}
                            max={count}
                            description={`Of ${count} locations.`}
                          />
                        )}
                      </form.AppField>
                    )}
                    <form.AppField name="recoveryThreshold">
                      {(field) => (
                        <field.NumberField label="Resolve after" min={1} max={10} description="Passes in a row." />
                      )}
                    </form.AppField>
                  </div>
                );
              }}
            </form.Subscribe>
            <form.Field name="severity">
              {(field) => (
                <Field>
                  <FieldLabel>Incident severity</FieldLabel>
                  <SegmentedControl
                    label="Incident severity"
                    value={field.state.value}
                    onChange={(v) => field.handleChange(v as CheckValues["severity"])}
                    items={SEVERITIES.map((s) => ({ value: s.value, label: s.label }))}
                  />
                  <FieldDescription>Where its incidents start; each can be changed on the incident.</FieldDescription>
                </Field>
              )}
            </form.Field>
          </FieldGroup>
        </FormSection>

        {error && (
          <InlineAlert tone="bad" title="Not saved" className="mt-6">
            {error}
          </InlineAlert>
        )}
      </div>

      <aside
        ref={dock}
        aria-label="Test"
        hidden={!testOpen}
        className="min-w-0 scroll-mt-20 xl:sticky xl:top-22 xl:max-h-[calc(100dvh-10rem)] xl:self-start xl:overflow-y-auto"
      >
        <div className="rounded-lg border bg-card p-5">
          <form.Subscribe selector={(state) => state.values}>
            {(formValues) => (
              <TestPanel
                org={org}
                project={project}
                values={formValues}
                runRef={runTest}
                onStatus={onTestStatus}
                onClose={() => setTestOpen(false)}
                onAddAssertion={(assertion) =>
                  form.setFieldValue("http.assertions", (assertions) => [...assertions, assertion])
                }
              />
            )}
          </form.Subscribe>
        </div>
      </aside>

      <ActionBar wide dirty={dirty}>
        {onCancel && (
          <Button type="button" variant="outline" onClick={onCancel}>
            Cancel
          </Button>
        )}
        {kind !== "heartbeat" && (
          <Button type="button" variant="outline" onClick={test} disabled={testing}>
            {testing ? <Spinner /> : <Play />}
            Run test
          </Button>
        )}
        <form.Subscribe selector={(state) => state.isSubmitting}>
          {(submitting) => (
            <Button type="submit" disabled={submitting}>
              {submitting && <Spinner />}
              {submitLabel}
            </Button>
          )}
        </form.Subscribe>
      </ActionBar>

      {proposal && (
        <Modal
          open={reviewing}
          onOpenChange={setReviewing}
          size="lg"
          title="The proposed repair"
          description="The script as it is on the left, with the repair on the right."
          footer={
            <>
              <Button type="button" variant="outline" onClick={() => setReviewing(false)}>
                Keep the current script
              </Button>
              <Button
                type="button"
                onClick={() => {
                  form.setFieldValue("browser.script", proposal);
                  setApplied(true);
                  setReviewing(false);
                }}
              >
                Apply the repair
              </Button>
            </>
          }
        >
          <form.Subscribe selector={(state) => [state.values.browser.script, state.values.browser.style] as const}>
            {([script, style]) => (
              <CodeDiff
                before={script}
                after={proposal}
                language={style === "bdd" ? "gherkin" : "typescript"}
                className="max-h-[60vh]"
              />
            )}
          </form.Subscribe>
        </Modal>
      )}

      <LeaveGuard
        shouldBlock={() => dirty && !saved.current}
        description="The changes to this check are lost if you leave now."
      />
    </form>
  );
}
