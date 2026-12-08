import type { Schemas } from "#/api/client";
import type { CheckKind } from "#/components/app/status";
import type { TlsValues } from "#/components/app/tls-fields";

export type Assertion = Schemas["Assertion"];
export type Header = Schemas["Header"];
export type Budget = Schemas["Budget"];
export type CapturePolicy = Schemas["CapturePolicy"];
export type CaptureMode = Schemas["CaptureMode"];
export type TlsOptions = Schemas["TlsOptions"];

export function emptyTls(): TlsValues {
  return { caBundle: "", clientCert: "", clientKey: "" };
}

export function tlsValues(options: TlsOptions | null | undefined): TlsValues {
  return {
    caBundle: options?.caBundle ?? "",
    clientCert: options?.clientCert ?? "",
    clientKey: options?.clientKey ?? "",
  };
}

/** Absent when nothing is set, so a definition without TLS options saves unchanged. */
export function tlsOf(values: TlsValues): TlsOptions | undefined {
  const text = (value: string) => value.trim() || null;
  const options = {
    caBundle: text(values.caBundle),
    clientCert: text(values.clientCert),
    clientKey: text(values.clientKey),
  };
  return options.caBundle || options.clientCert || options.clientKey ? options : undefined;
}

/** The browser context as the form edits it: every field present, blanks meaning unset. */
export type ContextValues = {
  device: string;
  viewportWidth: number | undefined;
  viewportHeight: number | undefined;
  locale: string;
  timezone: string;
  latitude: number | undefined;
  longitude: number | undefined;
  colorScheme: "" | "light" | "dark";
  baseUrl: string;
  extraHeaders: Header[];
  username: string;
  password: string;
  ignoreHttpsErrors: boolean;
  network: "" | Schemas["NetworkPreset"] | "custom";
  latencyMs: number | undefined;
  downloadKbps: number | undefined;
  uploadKbps: number | undefined;
  /** 1 leaves the CPU at full speed. */
  cpuSlowdown: number;
  reducedMotion: "" | Schemas["ReducedMotion"];
  permissions: Schemas["Permission"][];
  offline: boolean;
  userAgent: string;
  /** A storage state of the project, by name; blank starts signed out. */
  storageState: string;
  /** A HAR archive of the project, by name; blank answers from the network. */
  harArchive: string;
  harNotFound: Schemas["HarNotFound"];
  harUrl: string;
  proxyServer: string;
  proxyBypass: string;
  proxyUsername: string;
  proxyPassword: string;
};

export type BrowserName = Schemas["BrowserName"];
export type AuditCategory = Schemas["AuditCategory"];
export type LlmProviderFormat = Schemas["LlmProviderFormat"];
export type TriState = "any" | "true" | "false";

/** A unified Lighthouse + security-header audit check as the form edits it. */
export type AuditValues = {
  url: string;
  preset: Schemas["Device"];
  categories: AuditCategory[];
  includeCoverage: boolean;
  includeSelectorStats: boolean;
  budgets: {
    performance: number | undefined;
    accessibility: number | undefined;
    bestPractices: number | undefined;
    seo: number | undefined;
    security: number | undefined;
    lcpMs: number | undefined;
    fcpMs: number | undefined;
    cls: number | undefined;
    tbtMs: number | undefined;
    maxCriticalA11y: number | undefined;
    maxSeriousA11y: number | undefined;
    requireSecurityHeaders: string[];
  };
  device: string;
  viewportWidth: number | undefined;
  viewportHeight: number | undefined;
  extraHeaders: Header[];
  capture: CapturePolicy;
};

/** A V8 heap leak check as the form edits it. */
export type HeapValues = {
  url: string;
  setupScript: string;
  actionScript: string;
  iterations: number;
  budgets: {
    maxRetainedGrowthBytes: number | undefined;
    maxDetachedDomNodes: number | undefined;
    maxDuplicateStringBytes: number | undefined;
    forbiddenGrowingClasses: string[];
  };
  device: string;
  viewportWidth: number | undefined;
  viewportHeight: number | undefined;
  capture: CapturePolicy;
};

/** One MCP or WebMCP tool invocation as the form edits it. */
export type ToolCallValues = {
  name: string;
  argumentsJson: string;
  expectError: boolean;
  assertions: Assertion[];
};

/** A Streamable-HTTP MCP server check as the form edits it. */
export type McpValues = {
  url: string;
  headers: Header[];
  oauthDiscovery: boolean;
  expectedTools: string[];
  expectedSchemaSha256: string;
  toolCalls: ToolCallValues[];
  maxLatencyMs: number | undefined;
  tls: TlsValues;
};

/** A streaming LLM endpoint check as the form edits it. */
export type LlmValues = {
  url: string;
  providerFormat: LlmProviderFormat;
  model: string;
  prompt: string;
  system: string;
  headers: Header[];
  stream: boolean;
  maxTokens: number | undefined;
  temperature: number | undefined;
  maxTtftMs: number | undefined;
  minTokensPerSec: number | undefined;
  streamStallMs: number;
  maxTotalMs: number | undefined;
  jsonSchemaText: string;
  mustContain: string[];
  mustNotContain: string[];
  tls: TlsValues;
};

/** One expected WebMCP tool contract entry as the form edits it. */
export type ExpectedWebmcpToolValues = {
  name: string;
  requiredReadOnly: TriState;
  requiredConsequential: TriState;
  expectedInputSchemaSha256: string;
};

/** A WebMCP site contract check as the form edits it. */
export type WebmcpValues = {
  url: string;
  allFrames: boolean;
  expectedTools: ExpectedWebmcpToolValues[];
  forbidUnlistedTools: boolean;
  toolCalls: ToolCallValues[];
  setupScript: string;
  capture: CapturePolicy;
};

export function newToolCall(): ToolCallValues {
  return { name: "", argumentsJson: "{}", expectError: false, assertions: [] };
}

export function newExpectedWebmcpTool(): ExpectedWebmcpToolValues {
  return { name: "", requiredReadOnly: "any", requiredConsequential: "any", expectedInputSchemaSha256: "" };
}

function triStateFrom(value: boolean | null | undefined): TriState {
  if (value === true) return "true";
  if (value === false) return "false";
  return "any";
}

function triStateTo(value: TriState): boolean | null {
  if (value === "true") return true;
  if (value === "false") return false;
  return null;
}

function stringifyJson(value: unknown, fallback: string): string {
  if (value === undefined || value === null) return fallback;
  try {
    return JSON.stringify(value, null, 2);
  } catch {
    return fallback;
  }
}

/** Validates an optional JSON object field (blank defaults to `{}`). Returns an error message or undefined. */
export function validateJsonObject(text: string): string | undefined {
  if (!text.trim()) return undefined;
  try {
    const parsed: unknown = JSON.parse(text);
    if (parsed === null || typeof parsed !== "object" || Array.isArray(parsed)) {
      return 'Must be a JSON object (e.g. {"key": "value"}).';
    }
    return undefined;
  } catch {
    return "Must be valid JSON.";
  }
}

/** Validates an optional JSON Schema field (blank disables validation). Returns an error message or undefined. */
export function validateJsonSchema(text: string): string | undefined {
  if (!text.trim()) return undefined;
  try {
    const parsed: unknown = JSON.parse(text);
    if (typeof parsed !== "boolean" && (parsed === null || typeof parsed !== "object" || Array.isArray(parsed))) {
      return "Must be a JSON Schema object or boolean.";
    }
    return undefined;
  } catch {
    return "Must be valid JSON.";
  }
}

function parseToolArguments(text: string): unknown {
  if (!text.trim()) return {};
  try {
    return JSON.parse(text);
  } catch {
    return text;
  }
}

function parseJsonSchema(text: string): unknown {
  if (!text.trim()) return null;
  try {
    return JSON.parse(text);
  } catch {
    return text;
  }
}

/** An accessibility check as the form edits it: blank limits and minimums mean none. */
export type AccessibilityValues = {
  url: string;
  device: string;
  viewportWidth: number | undefined;
  viewportHeight: number | undefined;
  tags: string[];
  ignoreRules: string[];
  maxViolations: Record<Schemas["Impact"], number | undefined>;
  pageQuality: boolean;
  minSeo: number | undefined;
  minBestPractices: number | undefined;
  capture: CapturePolicy;
};

export const DEFAULT_ACCESSIBILITY_TAGS = ["wcag2a", "wcag2aa", "wcag21a", "wcag21aa"];

export type VariableRow = { name: string; value: string };

/** A browser check's screenshot options as the form edits them: masks one
 * selector per line, the allowed share of pixels as a percentage. */
export type VisualValues = {
  policy: "alert" | "record";
  mask: string;
  threshold: number | undefined;
  maxDiffPercent: number | undefined;
  maxDiffPixels: number | undefined;
};

export function emptyVisual(): VisualValues {
  return { policy: "alert", mask: "", threshold: undefined, maxDiffPercent: undefined, maxDiffPixels: undefined };
}

function visualValues(visual: Schemas["VisualOptions"] | null | undefined): VisualValues {
  if (!visual) return emptyVisual();
  return {
    policy: visual.policy ?? "alert",
    mask: (visual.mask ?? []).join("\n"),
    threshold: visual.threshold ?? undefined,
    maxDiffPercent: visual.maxDiffPixelRatio != null ? Number((visual.maxDiffPixelRatio * 100).toFixed(4)) : undefined,
    maxDiffPixels: visual.maxDiffPixels ?? undefined,
  };
}

/** The API's options, or nothing when the form keeps every default. */
function visualOf(values: VisualValues): Schemas["VisualOptions"] | undefined {
  const mask = values.mask
    .split("\n")
    .map((line) => line.trim())
    .filter(Boolean);
  const options: Schemas["VisualOptions"] = {
    policy: values.policy,
    ...(mask.length > 0 ? { mask } : {}),
    ...(values.threshold != null ? { threshold: values.threshold } : {}),
    ...(values.maxDiffPercent != null ? { maxDiffPixelRatio: values.maxDiffPercent / 100 } : {}),
    ...(values.maxDiffPixels != null ? { maxDiffPixels: values.maxDiffPixels } : {}),
  };
  return Object.keys(options).length === 1 && values.policy === "alert" ? undefined : options;
}

export type CheckValues = {
  kind: CheckKind;
  name: string;
  /** Blank runs the check with its project's values alone. */
  environmentId: string;
  /** Blank connects straight from the locations. */
  tunnelId: string;
  variables: VariableRow[];
  enabled: boolean;
  intervalSeconds: number;
  timeoutMs: number;
  retries: number;
  retryDelaySeconds: number;
  retryBackoff: Schemas["RetryBackoff"];
  retryElsewhere: boolean;
  degradedMs: number | undefined;
  failureThreshold: number;
  recoveryThreshold: number;
  locationQuorum: number;
  runStrategy: Schemas["RunStrategy"];
  severity: Schemas["Severity"];
  tags: string;
  /** Comma separated: labels a runner must carry, every one, to run the check. */
  runnerLabels: string;
  locations: string[];
  http: {
    method: string;
    url: string;
    headers: Header[];
    body: string;
    followRedirects: boolean;
    verifyTls: boolean;
    assertions: Assertion[];
    tls: TlsValues;
  };
  tcp: { host: string; port: number; send: string; assertions: Assertion[] };
  browser: {
    script: string;
    style: ScriptStyle;
    /** At least one; a check with several runs every test on each. */
    browsers: BrowserName[];
    capture: CapturePolicy;
    context: ContextValues;
    /** Kept as saved; set through the API. */
    tls: TlsOptions | undefined;
    traceHosts: string[];
    visual: VisualValues;
    /** Bounds kept as typed, an empty one meaning none. */
    metricBudgets: MetricBudgetValues[];
  };
  performance: { url: string; device: Schemas["Device"]; budgets: Budget[]; capture: CapturePolicy };
  heartbeat: { periodSeconds: number; graceSeconds: number };
  dns: { name: string; recordType: Schemas["RecordType"]; nameserver: string; assertions: Assertion[] };
  ssl: { host: string; port: number; serverName: string; assertions: Assertion[]; tls: TlsValues };
  multistep: { steps: StepValues[]; tls: TlsValues };
  accessibility: AccessibilityValues;
  audit: AuditValues;
  heap: HeapValues;
  mcp: McpValues;
  llm: LlmValues;
  webmcp: WebmcpValues;
};

export type StepValues = {
  name: string;
  method: string;
  url: string;
  headers: Header[];
  body: string;
  assertions: Assertion[];
  extract: Schemas["Extract"][];
  /** A step's own TLS options, kept as saved; the form edits the check's. */
  tls: TlsOptions | undefined;
};

export function newStep(index: number): StepValues {
  return {
    name: index === 0 ? "Sign in" : `Step ${index + 1}`,
    method: index === 0 ? "POST" : "GET",
    url: "https://",
    headers: [],
    body: "",
    assertions: [{ source: "status_code", comparison: "less_than", target: "400" }],
    extract: [],
    tls: undefined,
  };
}

export type ScriptStyle = Schemas["ScriptStyle"];

export type MetricBudgetValues = { name: string; min: string; max: string };

const bound = (text: string): number | undefined => (text.trim() === "" ? undefined : Number(text));

/** What a new check's editor starts with, in each style. */
export const STARTER_SCRIPTS: Record<ScriptStyle, string> = {
  script: `await page.goto('https://example.com/');
await expect(page).toHaveTitle(/Example/);
`,
  test: `import { test, expect } from '@ferridriver/test';

test('home page loads', async ({ page }) => {
  await page.goto('https://example.com/');
  await expect(page).toHaveTitle(/Example/);
});
`,
  bdd: `Feature: Homepage health

  Scenario: Home page loads with expected content
    Given I navigate to "https://example.com/"
    Then the page title should contain "Example"
    And I should see "Example Domain"
`,
};

export const BODILESS = ["GET", "HEAD"];

function emptyContext(): ContextValues {
  return {
    device: "",
    viewportWidth: undefined,
    viewportHeight: undefined,
    locale: "",
    timezone: "",
    latitude: undefined,
    longitude: undefined,
    colorScheme: "",
    baseUrl: "",
    extraHeaders: [],
    username: "",
    password: "",
    ignoreHttpsErrors: false,
    network: "",
    latencyMs: undefined,
    downloadKbps: undefined,
    uploadKbps: undefined,
    cpuSlowdown: 1,
    reducedMotion: "",
    permissions: [],
    offline: false,
    userAgent: "",
    storageState: "",
    harArchive: "",
    harNotFound: "abort",
    harUrl: "",
    proxyServer: "",
    proxyBypass: "",
    proxyUsername: "",
    proxyPassword: "",
  };
}

const CAPTURE: CapturePolicy = { trace: "on_failure", video: "never", screenshot: "on_failure", har: "never" };
const TRACE_ONLY: CapturePolicy = { trace: "on_failure", video: "never", screenshot: "never", har: "never" };

export type CheckTemplate = {
  id: string;
  kind: CheckKind;
  title: string;
  description: string;
  badge: string;
  apply: (base: CheckValues) => CheckValues;
};

export const CHECK_TEMPLATES: readonly CheckTemplate[] = [
  {
    id: "api-json-health",
    kind: "http",
    title: "API JSON Health",
    description: "HTTP GET returning 200 with a JSONPath body assertion.",
    badge: "GET · JSONPath",
    apply: (base) => ({
      ...base,
      kind: "http",
      name: "API JSON health",
      tags: "api, health",
      http: {
        ...base.http,
        method: "GET",
        url: "https://api.example.com/health",
        headers: [{ name: "Accept", value: "application/json" }],
        assertions: [
          { source: "status_code", comparison: "equals", target: "200" },
          { source: "json_body", property: "$.status", comparison: "equals", target: "ok" },
        ],
      },
    }),
  },
  {
    id: "graphql-health",
    kind: "http",
    title: "GraphQL Health",
    description: "HTTP POST sending { __typename } and asserting $.data is present.",
    badge: "POST · GraphQL",
    apply: (base) => ({
      ...base,
      kind: "http",
      name: "GraphQL health",
      tags: "api, graphql",
      http: {
        ...base.http,
        method: "POST",
        url: "https://api.example.com/graphql",
        headers: [{ name: "Content-Type", value: "application/json" }],
        body: JSON.stringify({ query: "{ __typename }" }),
        assertions: [
          { source: "status_code", comparison: "equals", target: "200" },
          { source: "json_body", property: "$.data", comparison: "not_empty", target: "" },
        ],
      },
    }),
  },
  {
    id: "login-totp",
    kind: "browser",
    title: "Login Flow + TOTP MFA",
    description: "Browser journey signing in with secrets and a live TOTP authenticator code.",
    badge: "MFA · TOTP",
    apply: (base) => ({
      ...base,
      kind: "browser",
      name: "Login flow + TOTP MFA",
      tags: "auth, mfa",
      intervalSeconds: 600,
      timeoutMs: 60_000,
      browser: {
        ...base.browser,
        style: "test",
        script: `import { test, expect } from '@ferridriver/test';

test('sign in with TOTP MFA', async ({ page }) => {
  await page.goto('https://app.example.com/login');
  await page.getByLabel('Email').fill(process.env.TEST_EMAIL ?? '');
  await page.getByLabel('Password').fill(process.env.TEST_PASSWORD ?? '');
  await page.getByRole('button', { name: /sign in/i }).click();

  const code = await page.totp(process.env.TOTP_SECRET ?? '');
  await page.getByLabel(/verification code|authenticator/i).fill(code);
  await page.getByRole('button', { name: /verify|continue/i }).click();

  await expect(page).toHaveURL(/\\/dashboard/);
});
`,
      },
    }),
  },
  {
    id: "checkout-metric",
    kind: "browser",
    title: "Checkout & Custom Metric",
    description: "Browser journey recording check.metric('checkout_ms', …) against a latency budget.",
    badge: "Metric budget",
    apply: (base) => ({
      ...base,
      kind: "browser",
      name: "Checkout flow + latency budget",
      tags: "checkout, revenue",
      intervalSeconds: 600,
      timeoutMs: 60_000,
      browser: {
        ...base.browser,
        style: "test",
        script: `import { test, expect } from '@ferridriver/test';

test('checkout completes within budget', async ({ page }) => {
  await page.goto('https://shop.example.com/cart');
  const started = Date.now();
  await page.getByRole('button', { name: /checkout/i }).click();
  await expect(page.getByRole('heading', { name: /order summary/i })).toBeVisible();
  check.metric('checkout_ms', Date.now() - started, { unit: 'ms' });
});
`,
        metricBudgets: [{ name: "checkout_ms", min: "", max: "3000" }],
      },
    }),
  },
  {
    id: "bdd-gherkin",
    kind: "browser",
    title: "BDD Gherkin Feature",
    description: "Declarative .feature scenarios run directly by ferridriver-bdd with {{VAR}} placeholders.",
    badge: "BDD · .feature",
    apply: (base) => ({
      ...base,
      kind: "browser",
      name: "Homepage BDD journey",
      tags: "bdd, smoke",
      intervalSeconds: 600,
      timeoutMs: 60_000,
      browser: {
        ...base.browser,
        style: "bdd",
        script: STARTER_SCRIPTS.bdd,
      },
    }),
  },
  {
    id: "core-web-vitals",
    kind: "performance",
    title: "Core Web Vitals Budget",
    description: "Desktop audit enforcing LCP ≤ 2.5 s, CLS ≤ 0.1 and FCP ≤ 1.8 s.",
    badge: "LCP · CLS · FCP",
    apply: (base) => ({
      ...base,
      kind: "performance",
      name: "Core Web Vitals budget",
      tags: "performance, vitals",
      intervalSeconds: 600,
      timeoutMs: 60_000,
      performance: {
        ...base.performance,
        url: "https://example.com/",
        device: "desktop",
        budgets: [
          { metric: "lcp", max: 2500 },
          { metric: "cls", max: 0.1 },
          { metric: "fcp", max: 1800 },
        ],
      },
    }),
  },
  {
    id: "wcag-seo-audit",
    kind: "accessibility",
    title: "WCAG 2.1 AA + SEO & Security Audit",
    description: "axe-core WCAG 2.1 AA check with zero critical/serious issues plus SEO & best-practices scores.",
    badge: "WCAG · SEO",
    apply: (base) => ({
      ...base,
      kind: "accessibility",
      name: "WCAG 2.1 AA + SEO & security audit",
      tags: "accessibility, seo",
      intervalSeconds: 600,
      timeoutMs: 60_000,
      accessibility: {
        ...base.accessibility,
        url: "https://example.com/",
        tags: [...DEFAULT_ACCESSIBILITY_TAGS],
        maxViolations: { critical: 0, serious: 0, moderate: undefined, minor: undefined },
        pageQuality: true,
        minSeo: 85,
        minBestPractices: 85,
      },
    }),
  },
  {
    id: "auth-authenticated-api",
    kind: "multistep",
    title: "Auth → Authenticated API",
    description: "POST credentials, extract a secret bearer token, then GET a protected endpoint.",
    badge: "2 steps · Extract",
    apply: (base) => ({
      ...base,
      kind: "multistep",
      name: "Auth → Authenticated API",
      tags: "api, auth",
      multistep: {
        ...base.multistep,
        steps: [
          {
            name: "Authenticate",
            method: "POST",
            url: "https://api.example.com/auth/login",
            headers: [{ name: "Content-Type", value: "application/json" }],
            body: JSON.stringify({ email: "{{TEST_EMAIL}}", password: "{{TEST_PASSWORD}}" }),
            assertions: [{ source: "status_code", comparison: "equals", target: "200" }],
            extract: [{ name: "token", source: "json_body", property: "$.access_token", secret: true }],
            tls: undefined,
          },
          {
            name: "Fetch protected resource",
            method: "GET",
            url: "https://api.example.com/v1/me",
            headers: [{ name: "Authorization", value: "Bearer {{token}}" }],
            body: "",
            assertions: [
              { source: "status_code", comparison: "equals", target: "200" },
              { source: "json_body", property: "$.id", comparison: "not_empty", target: "" },
            ],
            extract: [],
            tls: undefined,
          },
        ],
      },
    }),
  },
  {
    id: "ssl-expiry",
    kind: "ssl",
    title: "SSL Certificate Expiry",
    description: "Alert when a TLS certificate expires in fewer than 14 days.",
    badge: "TLS · < 14d",
    apply: (base) => ({
      ...base,
      kind: "ssl",
      name: "SSL certificate expiry",
      tags: "security, tls",
      intervalSeconds: 3600,
      ssl: {
        ...base.ssl,
        host: "example.com",
        port: 443,
        serverName: "",
        assertions: [{ source: "cert_expiry_days", comparison: "greater_than", target: "14" }],
      },
    }),
  },
];

let stagedTemplate: { id: string; at: number } | null = null;
let stagedUrl: { url: string; at: number } | null = null;
const STAGED_TTL_MS = 10_000;

/** Stages a starter template for the next new check form navigation. */
export function stageCheckTemplate(id: string): void {
  stagedTemplate = { id, at: Date.now() };
}

/** Clears any staged starter template (e.g. when choosing a blank check kind). */
export function clearStagedCheckTemplate(): void {
  stagedTemplate = null;
}

/** Stages a probed URL so the next new check form pre-fills its target fields. */
export function stageCheckUrl(url: string): void {
  stagedUrl = { url, at: Date.now() };
}

/** Clears any staged URL. */
export function clearStagedCheckUrl(): void {
  stagedUrl = null;
}

function activeStagedUrl(): string | null {
  if (!stagedUrl) return null;
  if (Date.now() - stagedUrl.at > STAGED_TTL_MS) {
    stagedUrl = null;
    return null;
  }
  if (typeof window !== "undefined") {
    const params = new URLSearchParams(window.location.search);
    if (params.get("recording")) return null;
  }
  return stagedUrl.url;
}

function applyUrl(base: CheckValues, rawUrl: string): CheckValues {
  let parsed: URL;
  try {
    parsed = new URL(rawUrl);
  } catch {
    return base;
  }
  const href = parsed.href;
  const host = parsed.hostname;
  const port = parsed.port ? Number(parsed.port) : parsed.protocol === "https:" ? 443 : 80;
  return {
    ...base,
    name: base.name || host,
    http: { ...base.http, url: href },
    performance: { ...base.performance, url: href },
    accessibility: { ...base.accessibility, url: href },
    audit: { ...base.audit, url: href },
    heap: { ...base.heap, url: href },
    mcp: { ...base.mcp, url: href },
    llm: { ...base.llm, url: href },
    webmcp: { ...base.webmcp, url: href },
    ssl: { ...base.ssl, host, port: parsed.protocol === "https:" ? port : 443 },
    dns: { ...base.dns, name: host },
    tcp: { ...base.tcp, host, port },
    browser: {
      ...base.browser,
      script: base.browser.script.replaceAll("https://example.com/", href),
    },
  };
}

/** Applies a starter template by id onto base check defaults. */
export function fromTemplate(id: string, locations: string[]): CheckValues {
  const base = baseDefaults(locations);
  const template = CHECK_TEMPLATES.find((entry) => entry.id === id);
  return template ? template.apply(base) : base;
}

function activeStagedTemplate(): CheckTemplate | null {
  if (!stagedTemplate) return null;
  if (Date.now() - stagedTemplate.at > STAGED_TTL_MS) {
    stagedTemplate = null;
    return null;
  }
  const template = CHECK_TEMPLATES.find((entry) => entry.id === stagedTemplate?.id) ?? null;
  if (!template) return null;
  if (typeof window !== "undefined") {
    const params = new URLSearchParams(window.location.search);
    if (params.get("recording")) return null;
    const urlKind = params.get("kind");
    if (urlKind && urlKind !== template.kind) return null;
  }
  return template;
}

function baseDefaults(locations: string[]): CheckValues {
  return {
    kind: "http",
    name: "",
    environmentId: "",
    tunnelId: "",
    variables: [],
    enabled: true,
    intervalSeconds: 300,
    timeoutMs: 10_000,
    retries: 0,
    retryDelaySeconds: 0,
    retryBackoff: "fixed",
    retryElsewhere: false,
    degradedMs: undefined,
    failureThreshold: 1,
    recoveryThreshold: 1,
    locationQuorum: 1,
    runStrategy: "parallel",
    severity: "major",
    tags: "",
    runnerLabels: "",
    locations,
    http: {
      method: "GET",
      url: "https://",
      headers: [],
      body: "",
      followRedirects: true,
      verifyTls: true,
      assertions: [
        { source: "status_code", comparison: "less_than", target: "400" },
        { source: "cert_expiry_days", comparison: "greater_than", target: "14" },
      ],
      tls: emptyTls(),
    },
    tcp: { host: "", port: 443, send: "", assertions: [] },
    browser: {
      script: STARTER_SCRIPTS.script,
      style: "script",
      browsers: ["chromium"],
      capture: CAPTURE,
      context: emptyContext(),
      tls: undefined,
      traceHosts: [],
      visual: emptyVisual(),
      metricBudgets: [],
    },
    performance: {
      url: "https://",
      device: "desktop",
      budgets: [
        { metric: "lcp", max: 2500 },
        { metric: "cls", max: 0.1 },
      ],
      capture: TRACE_ONLY,
    },
    heartbeat: { periodSeconds: 3600, graceSeconds: 300 },
    dns: {
      name: "",
      recordType: "A",
      nameserver: "",
      assertions: [{ source: "record_count", comparison: "greater_than", target: "0" }],
    },
    ssl: {
      host: "",
      port: 443,
      serverName: "",
      assertions: [{ source: "cert_expiry_days", comparison: "greater_than", target: "14" }],
      tls: emptyTls(),
    },
    multistep: { steps: [newStep(0), newStep(1)], tls: emptyTls() },
    accessibility: {
      url: "https://",
      device: "",
      viewportWidth: undefined,
      viewportHeight: undefined,
      tags: DEFAULT_ACCESSIBILITY_TAGS,
      ignoreRules: [],
      maxViolations: { critical: 0, serious: 0, moderate: undefined, minor: undefined },
      pageQuality: false,
      minSeo: undefined,
      minBestPractices: undefined,
      capture: TRACE_ONLY,
    },
    audit: {
      url: "https://",
      preset: "mobile",
      categories: [],
      includeCoverage: false,
      includeSelectorStats: false,
      budgets: {
        performance: undefined,
        accessibility: undefined,
        bestPractices: undefined,
        seo: undefined,
        security: undefined,
        lcpMs: undefined,
        fcpMs: undefined,
        cls: undefined,
        tbtMs: undefined,
        maxCriticalA11y: undefined,
        maxSeriousA11y: undefined,
        requireSecurityHeaders: [],
      },
      device: "",
      viewportWidth: undefined,
      viewportHeight: undefined,
      extraHeaders: [],
      capture: TRACE_ONLY,
    },
    heap: {
      url: "https://",
      setupScript: "",
      actionScript: "await page.reload();",
      iterations: 5,
      budgets: {
        maxRetainedGrowthBytes: undefined,
        maxDetachedDomNodes: undefined,
        maxDuplicateStringBytes: undefined,
        forbiddenGrowingClasses: [],
      },
      device: "",
      viewportWidth: undefined,
      viewportHeight: undefined,
      capture: TRACE_ONLY,
    },
    mcp: {
      url: "https://",
      headers: [],
      oauthDiscovery: false,
      expectedTools: [],
      expectedSchemaSha256: "",
      toolCalls: [],
      maxLatencyMs: undefined,
      tls: emptyTls(),
    },
    llm: {
      url: "https://",
      providerFormat: "openai_chat",
      model: "gpt-4o-mini",
      prompt: "Reply with ok.",
      system: "",
      headers: [],
      stream: true,
      maxTokens: undefined,
      temperature: undefined,
      maxTtftMs: undefined,
      minTokensPerSec: undefined,
      streamStallMs: 15_000,
      maxTotalMs: undefined,
      jsonSchemaText: "",
      mustContain: [],
      mustNotContain: [],
      tls: emptyTls(),
    },
    webmcp: {
      url: "https://",
      allFrames: true,
      expectedTools: [],
      forbidUnlistedTools: false,
      toolCalls: [],
      setupScript: "",
      capture: TRACE_ONLY,
    },
  };
}

export function defaults(locations: string[]): CheckValues {
  const base = baseDefaults(locations);
  const template = activeStagedTemplate();
  if (template) return template.apply(base);
  const url = activeStagedUrl();
  return url ? applyUrl(base, url) : base;
}

function contextValues(context: Schemas["BrowserContext"] | undefined): ContextValues {
  const values = emptyContext();
  if (!context) return values;
  return {
    device: context.device ?? "",
    viewportWidth: context.viewport?.width,
    viewportHeight: context.viewport?.height,
    locale: context.locale ?? "",
    timezone: context.timezone ?? "",
    latitude: context.geolocation?.latitude,
    longitude: context.geolocation?.longitude,
    colorScheme: context.colorScheme ?? "",
    baseUrl: context.baseUrl ?? "",
    extraHeaders: context.extraHeaders ?? [],
    username: context.httpCredentials?.username ?? "",
    password: context.httpCredentials?.password ?? "",
    ignoreHttpsErrors: context.ignoreHttpsErrors ?? false,
    network: context.network ? (context.network.preset ?? "custom") : "",
    latencyMs: context.network?.latencyMs ?? undefined,
    downloadKbps: context.network?.downloadKbps ?? undefined,
    uploadKbps: context.network?.uploadKbps ?? undefined,
    cpuSlowdown: context.cpuSlowdown ?? 1,
    reducedMotion: context.reducedMotion ?? "",
    permissions: context.permissions ?? [],
    offline: context.offline ?? false,
    userAgent: context.userAgent ?? "",
    storageState: context.storageState ?? "",
    harArchive: context.har?.archive ?? "",
    harNotFound: context.har?.notFound ?? "abort",
    harUrl: context.har?.url ?? "",
    proxyServer: context.proxy?.server ?? "",
    proxyBypass: context.proxy?.bypass ?? "",
    proxyUsername: context.proxy?.username ?? "",
    proxyPassword: context.proxy?.password ?? "",
  };
}

/** Seeds the form from a saved check. */
export function fromCheck(check: Schemas["Check"]): CheckValues {
  const base = baseDefaults(check.locations);
  const values: CheckValues = {
    ...base,
    kind: check.kind,
    name: check.name,
    environmentId: check.environmentId ?? "",
    tunnelId: check.tunnelId ?? "",
    variables: Object.entries(check.variables).map(([name, value]) => ({ name, value })),
    enabled: check.enabled,
    intervalSeconds: check.intervalSeconds,
    timeoutMs: check.timeoutMs,
    retries: check.retries,
    retryDelaySeconds: check.retryDelaySeconds ?? 0,
    retryBackoff: check.retryBackoff ?? "fixed",
    retryElsewhere: check.retryElsewhere ?? false,
    degradedMs: check.degradedMs ?? undefined,
    failureThreshold: check.failureThreshold,
    recoveryThreshold: check.recoveryThreshold,
    locationQuorum: check.locationQuorum ?? 1,
    runStrategy: check.runStrategy ?? "parallel",
    severity: check.severity,
    tags: check.tags.join(", "),
    runnerLabels: check.runnerLabels.join(", "),
  };
  if (check.kind === "http")
    values.http = {
      method: check.config.method ?? "GET",
      url: check.config.url,
      headers: check.config.headers ?? [],
      body: check.config.body ?? "",
      followRedirects: check.config.followRedirects ?? true,
      verifyTls: check.config.verifyTls ?? true,
      assertions: check.config.assertions ?? [],
      tls: tlsValues(check.config.tls),
    };
  if (check.kind === "tcp")
    values.tcp = {
      host: check.config.host,
      port: check.config.port,
      send: check.config.send ?? "",
      assertions: check.config.assertions ?? [],
    };
  if (check.kind === "browser")
    values.browser = {
      script: check.config.script,
      style: check.config.style ?? "test",
      browsers:
        check.config.browsers && check.config.browsers.length > 0
          ? check.config.browsers
          : [check.config.browser ?? "chromium"],
      capture: { ...base.browser.capture, ...check.config.capture },
      context: contextValues(check.config.context),
      tls: check.config.tls ?? undefined,
      traceHosts: check.config.traceHosts ?? [],
      metricBudgets: (check.config.metricBudgets ?? []).map((budget) => ({
        name: budget.name,
        min: budget.min == null ? "" : String(budget.min),
        max: budget.max == null ? "" : String(budget.max),
      })),
      visual: visualValues(check.config.visual),
    };
  if (check.kind === "performance")
    values.performance = {
      url: check.config.url,
      device: check.config.device ?? "desktop",
      budgets: check.config.budgets ?? [],
      capture: check.config.capture ?? base.performance.capture,
    };
  if (check.kind === "dns")
    values.dns = {
      name: check.config.name,
      recordType: check.config.recordType ?? "A",
      nameserver: check.config.nameserver ?? "",
      assertions: check.config.assertions ?? [],
    };
  if (check.kind === "ssl")
    values.ssl = {
      host: check.config.host,
      port: check.config.port ?? 443,
      serverName: check.config.serverName ?? "",
      assertions: check.config.assertions ?? [],
      tls: tlsValues(check.config.tls),
    };
  if (check.kind === "multistep")
    values.multistep = {
      steps: check.config.steps.map((step) => ({
        name: step.name,
        method: step.method ?? "GET",
        url: step.url,
        headers: step.headers ?? [],
        body: step.body ?? "",
        assertions: step.assertions ?? [],
        extract: step.extract ?? [],
        tls: step.tls ?? undefined,
      })),
      tls: tlsValues(check.config.tls),
    };
  if (check.kind === "accessibility") {
    const limits = check.config.maxViolations;
    values.accessibility = {
      url: check.config.url,
      device: check.config.device ?? "",
      viewportWidth: check.config.viewport?.width,
      viewportHeight: check.config.viewport?.height,
      tags: check.config.tags ?? DEFAULT_ACCESSIBILITY_TAGS,
      ignoreRules: check.config.ignoreRules ?? [],
      maxViolations: limits
        ? {
            critical: limits.critical ?? undefined,
            serious: limits.serious ?? undefined,
            moderate: limits.moderate ?? undefined,
            minor: limits.minor ?? undefined,
          }
        : base.accessibility.maxViolations,
      pageQuality: check.config.pageQuality != null,
      minSeo: check.config.pageQuality?.seo ?? undefined,
      minBestPractices: check.config.pageQuality?.bestPractices ?? undefined,
      capture: check.config.capture ?? base.accessibility.capture,
    };
  }
  if (check.kind === "heartbeat")
    values.heartbeat = {
      periodSeconds: check.config.periodSeconds,
      graceSeconds: check.config.graceSeconds ?? 0,
    };
  if (check.kind === "audit") {
    const b = check.config.budgets;
    values.audit = {
      url: check.config.url,
      preset: check.config.preset ?? "mobile",
      categories: check.config.categories ?? [],
      includeCoverage: check.config.includeCoverage ?? false,
      includeSelectorStats: check.config.includeSelectorStats ?? false,
      budgets: {
        performance: b?.performance ?? undefined,
        accessibility: b?.accessibility ?? undefined,
        bestPractices: b?.bestPractices ?? undefined,
        seo: b?.seo ?? undefined,
        security: b?.security ?? undefined,
        lcpMs: b?.lcpMs ?? undefined,
        fcpMs: b?.fcpMs ?? undefined,
        cls: b?.cls ?? undefined,
        tbtMs: b?.tbtMs ?? undefined,
        maxCriticalA11y: b?.maxCriticalA11y ?? undefined,
        maxSeriousA11y: b?.maxSeriousA11y ?? undefined,
        requireSecurityHeaders: b?.requireSecurityHeaders ?? [],
      },
      device: check.config.device ?? "",
      viewportWidth: check.config.viewport?.width,
      viewportHeight: check.config.viewport?.height,
      extraHeaders: check.config.extraHeaders ?? [],
      capture: check.config.capture ?? base.audit.capture,
    };
  }
  if (check.kind === "heap") {
    const b = check.config.budgets;
    values.heap = {
      url: check.config.url,
      setupScript: check.config.setupScript ?? "",
      actionScript: check.config.actionScript,
      iterations: check.config.iterations ?? 5,
      budgets: {
        maxRetainedGrowthBytes: b?.maxRetainedGrowthBytes ?? undefined,
        maxDetachedDomNodes: b?.maxDetachedDomNodes ?? undefined,
        maxDuplicateStringBytes: b?.maxDuplicateStringBytes ?? undefined,
        forbiddenGrowingClasses: b?.forbiddenGrowingClasses ?? [],
      },
      device: check.config.device ?? "",
      viewportWidth: check.config.viewport?.width,
      viewportHeight: check.config.viewport?.height,
      capture: check.config.capture ?? base.heap.capture,
    };
  }
  if (check.kind === "mcp") {
    values.mcp = {
      url: check.config.url,
      headers: check.config.headers ?? [],
      oauthDiscovery: check.config.oauthDiscovery ?? false,
      expectedTools: check.config.expectedTools ?? [],
      expectedSchemaSha256: check.config.expectedSchemaSha256 ?? "",
      toolCalls: (check.config.toolCalls ?? []).map((call) => ({
        name: call.name,
        argumentsJson: stringifyJson(call.arguments, "{}"),
        expectError: call.expectError ?? false,
        assertions: call.assertions ?? [],
      })),
      maxLatencyMs: check.config.maxLatencyMs ?? undefined,
      tls: tlsValues(check.config.tls),
    };
  }
  if (check.kind === "llm") {
    values.llm = {
      url: check.config.url,
      providerFormat: check.config.providerFormat ?? "openai_chat",
      model: check.config.model ?? "",
      prompt: check.config.prompt ?? "",
      system: check.config.system ?? "",
      headers: check.config.headers ?? [],
      stream: check.config.stream ?? true,
      maxTokens: check.config.maxTokens ?? undefined,
      temperature: check.config.temperature ?? undefined,
      maxTtftMs: check.config.maxTtftMs ?? undefined,
      minTokensPerSec: check.config.minTokensPerSec ?? undefined,
      streamStallMs: check.config.streamStallMs ?? 15_000,
      maxTotalMs: check.config.maxTotalMs ?? undefined,
      jsonSchemaText: check.config.jsonSchema != null ? stringifyJson(check.config.jsonSchema, "") : "",
      mustContain: check.config.mustContain ?? [],
      mustNotContain: check.config.mustNotContain ?? [],
      tls: tlsValues(check.config.tls),
    };
  }
  if (check.kind === "webmcp") {
    values.webmcp = {
      url: check.config.url,
      allFrames: check.config.allFrames ?? true,
      expectedTools: (check.config.expectedTools ?? []).map((tool) => ({
        name: tool.name,
        requiredReadOnly: triStateFrom(tool.requiredReadOnly),
        requiredConsequential: triStateFrom(tool.requiredConsequential),
        expectedInputSchemaSha256: tool.expectedInputSchemaSha256 ?? "",
      })),
      forbidUnlistedTools: check.config.forbidUnlistedTools ?? false,
      toolCalls: (check.config.toolCalls ?? []).map((call) => ({
        name: call.name,
        argumentsJson: stringifyJson(call.arguments, "{}"),
        expectError: call.expectError ?? false,
        assertions: call.assertions ?? [],
      })),
      setupScript: check.config.setupScript ?? "",
      capture: check.config.capture ?? base.webmcp.capture,
    };
  }
  return values;
}

function contextOf(values: ContextValues): Schemas["BrowserContext"] {
  const text = (value: string) => value.trim() || null;
  const headers = values.extraHeaders.filter((h) => h.name.trim());
  return {
    device: text(values.device),
    viewport:
      values.viewportWidth && values.viewportHeight
        ? { width: values.viewportWidth, height: values.viewportHeight }
        : null,
    locale: text(values.locale),
    timezone: text(values.timezone),
    geolocation:
      values.latitude !== undefined && values.longitude !== undefined
        ? { latitude: values.latitude, longitude: values.longitude }
        : null,
    colorScheme: values.colorScheme || null,
    baseUrl: text(values.baseUrl),
    extraHeaders: headers.length > 0 ? headers : undefined,
    httpCredentials: values.username.trim() ? { username: values.username.trim(), password: values.password } : null,
    ignoreHttpsErrors: values.ignoreHttpsErrors || undefined,
    network: networkOf(values),
    cpuSlowdown: values.cpuSlowdown > 1 ? values.cpuSlowdown : null,
    reducedMotion: values.reducedMotion || null,
    permissions: values.permissions.length > 0 ? values.permissions : undefined,
    offline: values.offline || undefined,
    userAgent: text(values.userAgent),
    storageState: text(values.storageState),
    har: values.harArchive.trim()
      ? { archive: values.harArchive.trim(), notFound: values.harNotFound, url: text(values.harUrl) }
      : null,
    proxy: values.proxyServer.trim()
      ? {
          server: values.proxyServer.trim(),
          bypass: text(values.proxyBypass),
          username: text(values.proxyUsername),
          password: values.proxyPassword || null,
        }
      : null,
  };
}

function networkOf(values: ContextValues): Schemas["Network"] | null {
  switch (values.network) {
    case "":
      return null;
    case "custom":
      return {
        latencyMs: values.latencyMs ?? null,
        downloadKbps: values.downloadKbps ?? null,
        uploadKbps: values.uploadKbps ?? null,
      };
    default:
      return { preset: values.network };
  }
}

/** The `{ kind, config }` half of the API's check input. */
export function configOf(values: CheckValues): Schemas["CheckConfig"] {
  switch (values.kind) {
    case "http":
      return {
        kind: "http",
        config: {
          ...values.http,
          headers: values.http.headers.filter((h) => h.name.trim()),
          body: BODILESS.includes(values.http.method) ? null : values.http.body || null,
          tls: tlsOf(values.http.tls),
        },
      };
    case "tcp":
      return {
        kind: "tcp",
        config: {
          host: values.tcp.host.trim(),
          port: values.tcp.port,
          send: values.tcp.send || null,
          assertions: values.tcp.assertions,
        },
      };
    case "browser":
      return {
        kind: "browser",
        config: {
          script: values.browser.script,
          style: values.browser.style === "test" ? undefined : values.browser.style,
          browser: values.browser.browsers[0] ?? "chromium",
          browsers: values.browser.browsers.length > 1 ? values.browser.browsers : undefined,
          capture: values.browser.capture,
          context: contextOf(values.browser.context),
          tls: values.browser.tls,
          traceHosts: values.browser.traceHosts.length > 0 ? values.browser.traceHosts : undefined,
          metricBudgets:
            values.browser.metricBudgets.length > 0
              ? values.browser.metricBudgets.map((budget) => ({
                  name: budget.name,
                  min: bound(budget.min),
                  max: bound(budget.max),
                }))
              : undefined,
          visual: visualOf(values.browser.visual),
        },
      };
    case "performance":
      return { kind: "performance", config: values.performance };
    case "heartbeat":
      return { kind: "heartbeat", config: values.heartbeat };
    case "dns":
      return {
        kind: "dns",
        config: {
          name: values.dns.name.trim(),
          recordType: values.dns.recordType,
          nameserver: values.dns.nameserver.trim() || null,
          assertions: values.dns.assertions,
        },
      };
    case "ssl":
      return {
        kind: "ssl",
        config: {
          host: values.ssl.host.trim(),
          port: values.ssl.port,
          serverName: values.ssl.serverName.trim() || null,
          assertions: values.ssl.assertions,
          tls: tlsOf(values.ssl.tls),
        },
      };
    case "accessibility": {
      const a11y = values.accessibility;
      const limit = (value: number | undefined) => value ?? null;
      return {
        kind: "accessibility",
        config: {
          url: a11y.url,
          device: a11y.device.trim() || null,
          viewport:
            a11y.viewportWidth && a11y.viewportHeight
              ? { width: a11y.viewportWidth, height: a11y.viewportHeight }
              : null,
          tags: a11y.tags,
          ignoreRules: a11y.ignoreRules,
          maxViolations: {
            critical: limit(a11y.maxViolations.critical),
            serious: limit(a11y.maxViolations.serious),
            moderate: limit(a11y.maxViolations.moderate),
            minor: limit(a11y.maxViolations.minor),
          },
          pageQuality: a11y.pageQuality
            ? { seo: limit(a11y.minSeo), bestPractices: limit(a11y.minBestPractices) }
            : null,
          capture: a11y.capture,
        },
      };
    }
    case "audit": {
      const a = values.audit;
      const b = a.budgets;
      const headers = a.extraHeaders.filter((h) => h.name.trim());
      return {
        kind: "audit",
        config: {
          url: a.url,
          preset: a.preset,
          categories: a.categories,
          includeCoverage: a.includeCoverage,
          includeSelectorStats: a.includeSelectorStats,
          budgets: {
            performance: b.performance ?? null,
            accessibility: b.accessibility ?? null,
            bestPractices: b.bestPractices ?? null,
            seo: b.seo ?? null,
            security: b.security ?? null,
            lcpMs: b.lcpMs ?? null,
            fcpMs: b.fcpMs ?? null,
            cls: b.cls ?? null,
            tbtMs: b.tbtMs ?? null,
            maxCriticalA11y: b.maxCriticalA11y ?? null,
            maxSeriousA11y: b.maxSeriousA11y ?? null,
            requireSecurityHeaders: b.requireSecurityHeaders.map((s) => s.trim()).filter(Boolean),
          },
          device: a.device.trim() || null,
          viewport: a.viewportWidth && a.viewportHeight ? { width: a.viewportWidth, height: a.viewportHeight } : null,
          extraHeaders: headers,
          capture: a.capture,
        },
      };
    }
    case "heap": {
      const h = values.heap;
      const b = h.budgets;
      return {
        kind: "heap",
        config: {
          url: h.url,
          setupScript: h.setupScript.trim() ? h.setupScript : null,
          actionScript: h.actionScript,
          iterations: h.iterations,
          budgets: {
            maxRetainedGrowthBytes: b.maxRetainedGrowthBytes ?? null,
            maxDetachedDomNodes: b.maxDetachedDomNodes ?? null,
            maxDuplicateStringBytes: b.maxDuplicateStringBytes ?? null,
            forbiddenGrowingClasses: b.forbiddenGrowingClasses.map((s) => s.trim()).filter(Boolean),
          },
          device: h.device.trim() || null,
          viewport: h.viewportWidth && h.viewportHeight ? { width: h.viewportWidth, height: h.viewportHeight } : null,
          capture: h.capture,
        },
      };
    }
    case "mcp": {
      const m = values.mcp;
      return {
        kind: "mcp",
        config: {
          url: m.url,
          headers: m.headers.filter((h) => h.name.trim()),
          oauthDiscovery: m.oauthDiscovery,
          expectedTools: m.expectedTools.map((s) => s.trim()).filter(Boolean),
          expectedSchemaSha256: m.expectedSchemaSha256.trim() || null,
          toolCalls: m.toolCalls.map((call) => ({
            name: call.name.trim(),
            arguments: parseToolArguments(call.argumentsJson),
            expectError: call.expectError,
            assertions: call.assertions,
          })),
          maxLatencyMs: m.maxLatencyMs ?? null,
          tls: tlsOf(m.tls),
        },
      };
    }
    case "llm": {
      const l = values.llm;
      return {
        kind: "llm",
        config: {
          url: l.url,
          providerFormat: l.providerFormat,
          model: l.model.trim(),
          prompt: l.prompt,
          system: l.system.trim() ? l.system : null,
          headers: l.headers.filter((h) => h.name.trim()),
          stream: l.stream,
          maxTokens: l.maxTokens ?? null,
          temperature: l.temperature ?? null,
          maxTtftMs: l.maxTtftMs ?? null,
          minTokensPerSec: l.minTokensPerSec ?? null,
          streamStallMs: l.streamStallMs,
          maxTotalMs: l.maxTotalMs ?? null,
          jsonSchema: parseJsonSchema(l.jsonSchemaText),
          mustContain: l.mustContain.filter(Boolean),
          mustNotContain: l.mustNotContain.filter(Boolean),
          tls: tlsOf(l.tls),
        },
      };
    }
    case "webmcp": {
      const w = values.webmcp;
      return {
        kind: "webmcp",
        config: {
          url: w.url,
          allFrames: w.allFrames,
          expectedTools: w.expectedTools.map((tool) => ({
            name: tool.name.trim(),
            requiredReadOnly: triStateTo(tool.requiredReadOnly),
            requiredConsequential: triStateTo(tool.requiredConsequential),
            expectedInputSchemaSha256: tool.expectedInputSchemaSha256.trim() || null,
          })),
          forbidUnlistedTools: w.forbidUnlistedTools,
          toolCalls: w.toolCalls.map((call) => ({
            name: call.name.trim(),
            arguments: parseToolArguments(call.argumentsJson),
            expectError: call.expectError,
            assertions: call.assertions,
          })),
          setupScript: w.setupScript.trim() ? w.setupScript : null,
          capture: w.capture,
        },
      };
    }
    case "multistep":
      return {
        kind: "multistep",
        config: {
          steps: values.multistep.steps.map((step) => ({
            name: step.name.trim() || "Step",
            method: step.method,
            url: step.url,
            headers: step.headers.filter((h) => h.name.trim()),
            body: BODILESS.includes(step.method) ? null : step.body || null,
            assertions: step.assertions,
            extract: step.extract.filter((e) => e.name.trim()),
            tls: step.tls,
          })),
          tls: tlsOf(values.multistep.tls),
        },
      };
  }
}

export function inputFrom(values: CheckValues, version?: number): Schemas["CheckInput"] {
  return {
    ...configOf(values),
    environmentId: values.environmentId || null,
    tunnelId: tunnelOf(values),
    variables: variablesOf(values.variables),
    name: values.name.trim(),
    enabled: values.enabled,
    intervalSeconds: values.intervalSeconds,
    timeoutMs: values.timeoutMs,
    retries: values.retries,
    retryDelaySeconds: values.retries > 0 ? values.retryDelaySeconds : 0,
    retryBackoff: values.retryBackoff,
    retryElsewhere: values.retries > 0 && values.locations.length > 1 && values.retryElsewhere,
    degradedMs: values.degradedMs ?? null,
    failureThreshold: values.failureThreshold,
    recoveryThreshold: values.recoveryThreshold,
    locationQuorum: Math.min(values.locationQuorum, Math.max(values.locations.length, 1)),
    runStrategy: values.runStrategy,
    severity: values.severity,
    tags: values.tags
      .split(",")
      .map((tag) => tag.trim())
      .filter(Boolean),
    runnerLabels: labelsOf(values),
    locations: values.locations,
    version,
  };
}

/** The runner labels the check requires, as the API takes them; none for a heartbeat. */
export function labelsOf(values: CheckValues): string[] {
  if (values.kind === "heartbeat") return [];
  return [
    ...new Set(
      values.runnerLabels
        .split(",")
        .map((label) => label.trim())
        .filter(Boolean),
    ),
  ];
}

export function canTunnel(kind: CheckKind): boolean {
  return kind !== "dns" && kind !== "heartbeat";
}

/** The chosen tunnel, dropped for a kind that cannot use one, so switching kind never saves a refused value. */
export function tunnelOf(values: CheckValues): string | null {
  return canTunnel(values.kind) ? values.tunnelId || null : null;
}

/** Rows with a name, as the map the API takes; a later row wins a repeated name. */
export function variablesOf(rows: VariableRow[]): Record<string, string> {
  return Object.fromEntries(rows.filter((row) => row.name.trim()).map((row) => [row.name.trim(), row.value]));
}

const CONTEXT_FIELDS: Record<string, string> = {
  device: "device",
  viewport: "viewportWidth",
  locale: "locale",
  timezone: "timezone",
  geolocation: "latitude",
  baseUrl: "baseUrl",
  extraHeaders: "extraHeaders",
  httpCredentials: "username",
  network: "network",
  cpuSlowdown: "cpuSlowdown",
  colorScheme: "colorScheme",
  ignoreHttpsErrors: "ignoreHttpsErrors",
  reducedMotion: "reducedMotion",
  permissions: "permissions",
  offline: "offline",
  userAgent: "userAgent",
  storageState: "storageState",
  "har.archive": "harArchive",
  "har.notFound": "harNotFound",
  "har.url": "harUrl",
  har: "harArchive",
  "proxy.server": "proxyServer",
  "proxy.bypass": "proxyBypass",
  "proxy.username": "proxyUsername",
  "proxy.password": "proxyPassword",
  proxy: "proxyServer",
};

const ACCESSIBILITY_FIELDS: Record<string, string> = {
  viewport: "viewportWidth",
  pageQuality: "minSeo",
};

/**
 * The form field an API error's `field` (`config.url`,
 * `config.assertions.2`) belongs to, for a check of `kind`.
 */
/** The form's name for each screenshot option the API names. */
const VISUAL_FIELDS: Record<string, keyof VisualValues> = {
  policy: "policy",
  mask: "mask",
  threshold: "threshold",
  maxDiffPixelRatio: "maxDiffPercent",
  maxDiffPixels: "maxDiffPixels",
};

export function formField(kind: CheckKind, field: string): string | undefined {
  const [head, key, rest, leaf] = field.split(".");
  if (head !== "config") return field;
  if (key === "capture")
    return kind === "browser" ||
      kind === "performance" ||
      kind === "accessibility" ||
      kind === "audit" ||
      kind === "heap" ||
      kind === "webmcp"
      ? `${kind}.capture`
      : undefined;
  if (kind === "accessibility" && key && ACCESSIBILITY_FIELDS[key]) return `accessibility.${ACCESSIBILITY_FIELDS[key]}`;
  if ((kind === "audit" || kind === "heap") && key === "viewport") return `${kind}.viewportWidth`;
  if ((kind === "audit" || kind === "heap") && key === "budgets" && rest) return `${kind}.budgets.${rest}`;
  if (kind === "mcp" && key === "toolCalls") return "mcp.toolCalls";
  if (kind === "webmcp" && (key === "expectedTools" || key === "toolCalls")) return `webmcp.${key}`;
  if (kind === "llm" && key === "jsonSchema") return "llm.jsonSchemaText";
  if (kind === "browser" && (key === "browser" || key === "browsers")) return "browser.browsers";
  if (kind === "browser" && key === "context") {
    const name = (leaf && CONTEXT_FIELDS[`${rest}.${leaf}`]) || (rest && CONTEXT_FIELDS[rest]);
    return name ? `browser.context.${name}` : undefined;
  }
  if (kind === "browser" && key === "visual")
    return rest && VISUAL_FIELDS[rest] ? `browser.visual.${VISUAL_FIELDS[rest]}` : "browser.visual.policy";
  if ((kind === "http" || kind === "dns" || kind === "ssl" || kind === "tcp") && key === "assertions")
    return `${kind}.assertions`;
  if (kind === "multistep" && key === "steps") return "multistep.steps";
  return key ? `${kind}.${key}` : undefined;
}
