import type { Schemas } from "#/api/client";
import type { CheckKind } from "#/components/app/status";

export type Assertion = Schemas["Assertion"];
export type Header = Schemas["Header"];
export type Budget = Schemas["Budget"];
export type CapturePolicy = Schemas["CapturePolicy"];
export type CaptureMode = Schemas["CaptureMode"];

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
};

export type CheckValues = {
  kind: CheckKind;
  name: string;
  projectId: string;
  enabled: boolean;
  intervalSeconds: number;
  timeoutMs: number;
  retries: number;
  retryDelaySeconds: number;
  retryBackoff: Schemas["RetryBackoff"];
  degradedMs: number | undefined;
  failureThreshold: number;
  recoveryThreshold: number;
  locationQuorum: number;
  runStrategy: Schemas["RunStrategy"];
  tags: string;
  locations: string[];
  http: {
    method: string;
    url: string;
    headers: Header[];
    body: string;
    followRedirects: boolean;
    verifyTls: boolean;
    assertions: Assertion[];
  };
  tcp: { host: string; port: number };
  browser: {
    script: string;
    browser: "chromium" | "firefox" | "webkit";
    capture: CapturePolicy;
    context: ContextValues;
  };
  performance: { url: string; device: Schemas["Device"]; budgets: Budget[]; capture: CapturePolicy };
  heartbeat: { periodSeconds: number; graceSeconds: number };
};

const SCRIPT = `import { test, expect } from '@ferridriver/test';

test('home page loads', async ({ page }) => {
  await page.goto('https://example.com/');
  await expect(page).toHaveTitle(/Example/);
});
`;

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
  };
}

export function defaults(projectId: string, locations: string[]): CheckValues {
  return {
    kind: "http",
    name: "",
    projectId,
    enabled: true,
    intervalSeconds: 300,
    timeoutMs: 10_000,
    retries: 0,
    retryDelaySeconds: 0,
    retryBackoff: "fixed",
    degradedMs: undefined,
    failureThreshold: 1,
    recoveryThreshold: 1,
    locationQuorum: 1,
    runStrategy: "parallel",
    tags: "",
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
    },
    tcp: { host: "", port: 443 },
    browser: {
      script: SCRIPT,
      browser: "chromium",
      capture: { trace: "on_failure", video: "never" },
      context: emptyContext(),
    },
    performance: {
      url: "https://",
      device: "desktop",
      budgets: [
        { metric: "lcp", max: 2500 },
        { metric: "cls", max: 0.1 },
      ],
      capture: { trace: "on_failure", video: "never" },
    },
    heartbeat: { periodSeconds: 3600, graceSeconds: 300 },
  };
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
  };
}

/** Seeds the form from a saved check. */
export function fromCheck(check: Schemas["Check"]): CheckValues {
  const base = defaults(check.projectId, check.locations);
  const values: CheckValues = {
    ...base,
    kind: check.kind,
    name: check.name,
    enabled: check.enabled,
    intervalSeconds: check.intervalSeconds,
    timeoutMs: check.timeoutMs,
    retries: check.retries,
    retryDelaySeconds: check.retryDelaySeconds ?? 0,
    retryBackoff: check.retryBackoff ?? "fixed",
    degradedMs: check.degradedMs ?? undefined,
    failureThreshold: check.failureThreshold,
    recoveryThreshold: check.recoveryThreshold,
    locationQuorum: check.locationQuorum ?? 1,
    runStrategy: check.runStrategy ?? "parallel",
    tags: check.tags.join(", "),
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
    };
  if (check.kind === "tcp") values.tcp = check.config;
  if (check.kind === "browser")
    values.browser = {
      script: check.config.script,
      browser: check.config.browser ?? "chromium",
      capture: check.config.capture ?? base.browser.capture,
      context: contextValues(check.config.context),
    };
  if (check.kind === "performance")
    values.performance = {
      url: check.config.url,
      device: check.config.device ?? "desktop",
      budgets: check.config.budgets ?? [],
      capture: check.config.capture ?? base.performance.capture,
    };
  if (check.kind === "heartbeat")
    values.heartbeat = {
      periodSeconds: check.config.periodSeconds,
      graceSeconds: check.config.graceSeconds ?? 0,
    };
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
  };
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
        },
      };
    case "tcp":
      return { kind: "tcp", config: values.tcp };
    case "browser":
      return {
        kind: "browser",
        config: {
          script: values.browser.script,
          browser: values.browser.browser,
          capture: values.browser.capture,
          context: contextOf(values.browser.context),
        },
      };
    case "performance":
      return { kind: "performance", config: values.performance };
    case "heartbeat":
      return { kind: "heartbeat", config: values.heartbeat };
  }
}

export function inputFrom(values: CheckValues, version?: number): Schemas["CheckInput"] {
  return {
    ...configOf(values),
    projectId: values.projectId,
    name: values.name.trim(),
    enabled: values.enabled,
    intervalSeconds: values.intervalSeconds,
    timeoutMs: values.timeoutMs,
    retries: values.retries,
    retryDelaySeconds: values.retries > 0 ? values.retryDelaySeconds : 0,
    retryBackoff: values.retryBackoff,
    degradedMs: values.degradedMs ?? null,
    failureThreshold: values.failureThreshold,
    recoveryThreshold: values.recoveryThreshold,
    locationQuorum: Math.min(values.locationQuorum, Math.max(values.locations.length, 1)),
    runStrategy: values.runStrategy,
    tags: values.tags
      .split(",")
      .map((tag) => tag.trim())
      .filter(Boolean),
    locations: values.locations,
    version,
  };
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
};

/**
 * The form field an API error's `field` (`config.url`,
 * `config.assertions.2`) belongs to, for a check of `kind`.
 */
export function formField(kind: CheckKind, field: string): string | undefined {
  const [head, key, rest] = field.split(".");
  if (head !== "config") return field;
  if (key === "capture") return kind === "browser" || kind === "performance" ? `${kind}.capture` : undefined;
  if (kind === "browser" && key === "context")
    return rest && CONTEXT_FIELDS[rest] ? `browser.context.${CONTEXT_FIELDS[rest]}` : undefined;
  if (kind === "http" && key === "assertions") return "http.assertions";
  return key ? `${kind}.${key}` : undefined;
}
