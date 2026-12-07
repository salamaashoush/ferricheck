import { describe, expect, test } from "bun:test";
import type { Schemas } from "#/api/client";
import {
  canTunnel,
  configOf,
  defaults,
  emptyTls,
  formField,
  fromCheck,
  inputFrom,
  labelsOf,
  newStep,
  tlsOf,
  tlsValues,
  tunnelOf,
  validateJsonObject,
  validateJsonSchema,
  variablesOf,
} from "#/components/app/check-form/values";
import type { CheckValues } from "#/components/app/check-form/values";

const LOCATION = "0190a0c0-0000-7000-8000-000000000001";

function form(patch: Partial<CheckValues> = {}): CheckValues {
  return { ...defaults([LOCATION]), name: "Checkout API", ...patch };
}

describe("the API's input from the form", () => {
  test("a new HTTP check saves its defaults as they are", () => {
    const input = inputFrom(form());
    expect(input).toMatchObject({
      kind: "http",
      name: "Checkout API",
      intervalSeconds: 300,
      timeoutMs: 10_000,
      retries: 0,
      retryDelaySeconds: 0,
      locations: [LOCATION],
      tags: [],
      runnerLabels: [],
      tunnelId: null,
      environmentId: null,
      degradedMs: null,
    });
  });

  test("names, tags and labels are trimmed, and labels kept once", () => {
    const input = inputFrom(form({ name: "  Checkout  ", tags: " payments, ,eu ", runnerLabels: "gpu, gpu ,eu" }));
    expect(input.name).toBe("Checkout");
    expect(input.tags).toEqual(["payments", "eu"]);
    expect(input.runnerLabels).toEqual(["gpu", "eu"]);
  });

  test("a retry delay and retrying elsewhere need retries, and elsewhere a second location", () => {
    expect(inputFrom(form({ retries: 0, retryDelaySeconds: 30 })).retryDelaySeconds).toBe(0);
    expect(inputFrom(form({ retries: 2, retryDelaySeconds: 30 })).retryDelaySeconds).toBe(30);
    expect(inputFrom(form({ retries: 2, retryElsewhere: true })).retryElsewhere).toBe(false);
    expect(inputFrom(form({ retries: 2, retryElsewhere: true, locations: [LOCATION, "b"] })).retryElsewhere).toBe(true);
  });

  test("the quorum never asks for more locations than the check runs in", () => {
    expect(inputFrom(form({ locationQuorum: 3 })).locationQuorum).toBe(1);
    expect(inputFrom(form({ locationQuorum: 3, locations: [] })).locationQuorum).toBe(1);
    expect(inputFrom(form({ locationQuorum: 2, locations: ["a", "b", "c"] })).locationQuorum).toBe(2);
  });

  test("the version goes with an edit", () => {
    expect(inputFrom(form(), 7).version).toBe(7);
  });
});

describe("each kind's config", () => {
  test("HTTP drops blank headers, and the body of a method that sends none", () => {
    const values = form();
    values.http = {
      ...values.http,
      method: "GET",
      body: "ignored",
      headers: [
        { name: "Accept", value: "application/json" },
        { name: " ", value: "x" },
      ],
    };
    const config = configOf(values);
    expect(config.kind).toBe("http");
    if (config.kind !== "http") return;
    expect(config.config.headers).toEqual([{ name: "Accept", value: "application/json" }]);
    expect(config.config.body).toBeNull();
    expect(config.config.tls).toBeUndefined();
    values.http.method = "POST";
    const posted = configOf(values);
    if (posted.kind === "http") expect(posted.config.body).toBe("ignored");
  });

  test("TCP, DNS and SSL trim what is typed, and blanks are null", () => {
    const tcp = configOf({
      ...form(),
      kind: "tcp",
      tcp: { host: " db.example.com ", port: 5432, send: "", assertions: [] },
    });
    expect(tcp).toEqual({ kind: "tcp", config: { host: "db.example.com", port: 5432, send: null, assertions: [] } });
    const dns = configOf({
      ...form(),
      kind: "dns",
      dns: { name: " example.com ", recordType: "MX", nameserver: " ", assertions: [] },
    });
    expect(dns).toEqual({
      kind: "dns",
      config: { name: "example.com", recordType: "MX", nameserver: null, assertions: [] },
    });
    const ssl = configOf({
      ...form(),
      kind: "ssl",
      ssl: { host: "example.com", port: 443, serverName: "", assertions: [], tls: emptyTls() },
    });
    if (ssl.kind === "ssl") {
      expect(ssl.config.serverName).toBeNull();
      expect(ssl.config.tls).toBeUndefined();
    }
  });

  test("a browser check with one browser names it alone, and empty lists stay out", () => {
    const config = configOf({ ...form(), kind: "browser" });
    if (config.kind !== "browser") throw new Error("not a browser check");
    expect(config.config.browser).toBe("chromium");
    expect(config.config.browsers).toBeUndefined();
    expect(config.config.traceHosts).toBeUndefined();
    expect(config.config.metricBudgets).toBeUndefined();
  });

  test("a browser check's metric budgets keep the bounds that were given", () => {
    const values = form({ kind: "browser" });
    values.browser = {
      ...values.browser,
      browsers: ["chromium", "firefox"],
      metricBudgets: [{ name: "checkout", min: "", max: "2500" }],
    };
    const config = configOf(values);
    if (config.kind !== "browser") throw new Error("not a browser check");
    expect(config.config.browsers).toEqual(["chromium", "firefox"]);
    expect(config.config.metricBudgets?.[0]?.name).toBe("checkout");
    expect(config.config.metricBudgets?.[0]?.max).toBe(2500);
    expect(config.config.metricBudgets?.[0]?.min ?? null).toBeNull();
  });

  test("a multistep check names unnamed steps and drops blank extractions", () => {
    const step = {
      ...newStep(0),
      name: " ",
      extract: [{ name: "", source: "json_body" as const, property: "$.id", secret: false }],
    };
    const config = configOf({ ...form(), kind: "multistep", multistep: { steps: [step], tls: emptyTls() } });
    if (config.kind !== "multistep") throw new Error("not a multistep check");
    expect(config.config.steps[0]?.name).toBe("Step");
    expect(config.config.steps[0]?.extract).toEqual([]);
  });

  test("accessibility limits left blank are null, and page quality is off unless asked", () => {
    const config = configOf({ ...form(), kind: "accessibility" });
    if (config.kind !== "accessibility") throw new Error("not an accessibility check");
    expect(config.config.maxViolations).toEqual({ critical: 0, serious: 0, moderate: null, minor: null });
    expect(config.config.pageQuality).toBeNull();
    expect(config.config.viewport).toBeNull();
    expect(config.config.device).toBeNull();
  });

  test("heartbeat and performance go as the form holds them", () => {
    const values = form();
    expect(configOf({ ...values, kind: "heartbeat" })).toEqual({ kind: "heartbeat", config: values.heartbeat });
    expect(configOf({ ...values, kind: "performance" })).toEqual({ kind: "performance", config: values.performance });
  });

  test("audit, heap, mcp, llm and webmcp round-trip cleanly between API Check and form state", () => {
    const baseCheck = {
      id: "0190a0c0-0000-7000-8000-000000000010",
      projectId: "0190a0c0-0000-7000-8000-000000000002",
      projectSlug: "demo",
      name: "Wave check",
      enabled: true,
      intervalSeconds: 600,
      timeoutMs: 60_000,
      retries: 0,
      failureThreshold: 1,
      recoveryThreshold: 1,
      severity: "major" as const,
      tags: ["wave"],
      runnerLabels: [],
      locations: [LOCATION],
      variables: {},
      reads: [],
      status: "passing",
      states: [],
      version: 1,
      createdAt: "2026-01-01T00:00:00Z",
      updatedAt: "2026-01-01T00:00:00Z",
    };

    const auditConfig: Schemas["AuditConfig"] = {
      url: "https://example.com/",
      preset: "desktop",
      categories: ["performance", "security"],
      includeCoverage: true,
      includeSelectorStats: false,
      budgets: {
        performance: 90,
        accessibility: 95,
        bestPractices: null,
        seo: 85,
        security: 80,
        lcpMs: 2500,
        fcpMs: 1800,
        cls: 0.1,
        tbtMs: 200,
        maxCriticalA11y: 0,
        maxSeriousA11y: 2,
        requireSecurityHeaders: ["csp-xss", "has-hsts"],
      },
      device: "Desktop Chrome",
      viewport: { width: 1440, height: 900 },
      extraHeaders: [{ name: "X-Test", value: "1" }],
      capture: { trace: "always", video: "never", screenshot: "never", har: "never" },
    };
    expect(configOf(fromCheck({ ...baseCheck, kind: "audit", config: auditConfig }))).toEqual({
      kind: "audit",
      config: auditConfig,
    });

    const heapConfig: Schemas["HeapConfig"] = {
      url: "https://app.example.com/",
      setupScript: "await page.waitForLoadState('networkidle');",
      actionScript: "await page.click('#refresh');",
      iterations: 8,
      budgets: {
        maxRetainedGrowthBytes: 5_000_000,
        maxDetachedDomNodes: 0,
        maxDuplicateStringBytes: 1_000_000,
        forbiddenGrowingClasses: ["Detached HTMLElement"],
      },
      device: null,
      viewport: { width: 1280, height: 720 },
      capture: { trace: "on_failure", video: "never", screenshot: "never", har: "never" },
    };
    expect(configOf(fromCheck({ ...baseCheck, kind: "heap", config: heapConfig }))).toEqual({
      kind: "heap",
      config: heapConfig,
    });

    const mcpConfig: Schemas["McpCheckConfig"] = {
      url: "https://mcp.example.com/mcp",
      headers: [{ name: "Authorization", value: "Bearer {{MCP_TOKEN}}" }],
      oauthDiscovery: true,
      expectedTools: ["search", "fetch"],
      expectedSchemaSha256: "a".repeat(64),
      toolCalls: [
        {
          name: "search",
          arguments: { query: "status" },
          expectError: false,
          assertions: [{ source: "body", comparison: "contains", target: "ok" }],
        },
      ],
      maxLatencyMs: 3000,
      tls: undefined,
    };
    expect(configOf(fromCheck({ ...baseCheck, kind: "mcp", config: mcpConfig }))).toEqual({
      kind: "mcp",
      config: mcpConfig,
    });

    const llmConfig: Schemas["LlmCheckConfig"] = {
      url: "https://api.openai.com/v1/chat/completions",
      providerFormat: "openai_chat",
      model: "gpt-4o-mini",
      prompt: 'Return JSON {"ok":true}',
      system: "Be concise.",
      headers: [{ name: "Authorization", value: "Bearer {{OPENAI_API_KEY}}" }],
      stream: true,
      maxTokens: 64,
      temperature: 0.2,
      maxTtftMs: 1500,
      minTokensPerSec: 25,
      streamStallMs: 10_000,
      maxTotalMs: 8000,
      jsonSchema: { type: "object", required: ["ok"] },
      mustContain: ["ok"],
      mustNotContain: ["error"],
      tls: undefined,
    };
    expect(configOf(fromCheck({ ...baseCheck, kind: "llm", config: llmConfig }))).toEqual({
      kind: "llm",
      config: llmConfig,
    });

    const webmcpConfig: Schemas["WebmcpCheckConfig"] = {
      url: "https://site.example.com/",
      allFrames: false,
      expectedTools: [
        {
          name: "lookup",
          requiredReadOnly: true,
          requiredConsequential: false,
          expectedInputSchemaSha256: "b".repeat(64),
        },
      ],
      forbidUnlistedTools: true,
      toolCalls: [
        {
          name: "lookup",
          arguments: { id: "123" },
          expectError: false,
          assertions: [{ source: "json_body", property: "$.found", comparison: "equals", target: "true" }],
        },
      ],
      setupScript: null,
      capture: { trace: "on_failure", video: "never", screenshot: "never", har: "never" },
    };
    expect(configOf(fromCheck({ ...baseCheck, kind: "webmcp", config: webmcpConfig }))).toEqual({
      kind: "webmcp",
      config: webmcpConfig,
    });
  });

  test("JSON validators accept blanks and valid payloads and reject invalid JSON", () => {
    expect(validateJsonObject("")).toBeUndefined();
    expect(validateJsonObject('{"a": 1}')).toBeUndefined();
    expect(validateJsonObject("[1, 2]")).toBeDefined();
    expect(validateJsonObject("{bad")).toBeDefined();

    expect(validateJsonSchema("")).toBeUndefined();
    expect(validateJsonSchema('{"type": "object"}')).toBeUndefined();
    expect(validateJsonSchema("true")).toBeUndefined();
    expect(validateJsonSchema("123")).toBeDefined();
    expect(validateJsonSchema("{bad")).toBeDefined();
  });
});

describe("TLS options", () => {
  test("absent when nothing is set, so a check without them saves unchanged", () => {
    expect(tlsOf(emptyTls())).toBeUndefined();
    expect(tlsOf({ caBundle: "  ", clientCert: "", clientKey: "" })).toBeUndefined();
  });

  test("a set one goes with the others as null, and reads back", () => {
    const options = tlsOf({ caBundle: "PEM", clientCert: "", clientKey: "" });
    expect(options).toEqual({ caBundle: "PEM", clientCert: null, clientKey: null });
    expect(tlsValues(options)).toEqual({ caBundle: "PEM", clientCert: "", clientKey: "" });
    expect(tlsValues(null)).toEqual(emptyTls());
  });
});

describe("tunnels, labels and variables", () => {
  test("a kind that cannot tunnel never saves a tunnel", () => {
    expect(canTunnel("http")).toBe(true);
    expect(canTunnel("dns")).toBe(false);
    expect(canTunnel("heartbeat")).toBe(false);
    expect(tunnelOf(form({ kind: "dns", tunnelId: "t1" }))).toBeNull();
    expect(tunnelOf(form({ kind: "http", tunnelId: "t1" }))).toBe("t1");
    expect(tunnelOf(form({ kind: "http", tunnelId: "" }))).toBeNull();
  });

  test("a heartbeat runs nowhere, so it requires no runner labels", () => {
    expect(labelsOf(form({ kind: "heartbeat", runnerLabels: "gpu" }))).toEqual([]);
  });

  test("variables without a name are dropped, and a later name wins", () => {
    expect(
      variablesOf([
        { name: " TOKEN ", value: "a" },
        { name: "", value: "lost" },
        { name: "TOKEN", value: "b" },
      ]),
    ).toEqual({ TOKEN: "b" });
  });
});

describe("the form field an API error belongs to", () => {
  test("fields outside the config are the form's own", () => {
    expect(formField("http", "name")).toBe("name");
  });

  test("config fields map per kind", () => {
    expect(formField("http", "config.url")).toBe("http.url");
    expect(formField("http", "config.assertions.2")).toBe("http.assertions");
    expect(formField("multistep", "config.steps.1.url")).toBe("multistep.steps");
    expect(formField("browser", "config.browsers")).toBe("browser.browsers");
    expect(formField("browser", "config.context.viewport")).toBe("browser.context.viewportWidth");
    expect(formField("browser", "config.context.proxy.username")).toBe("browser.context.proxyUsername");
    expect(formField("browser", "config.context.nothing")).toBeUndefined();
    expect(formField("browser", "config.visual.maxDiffPixelRatio")).toBe("browser.visual.maxDiffPercent");
    expect(formField("browser", "config.visual.other")).toBe("browser.visual.policy");
    expect(formField("accessibility", "config.pageQuality")).toBe("accessibility.minSeo");
    expect(formField("performance", "config.capture")).toBe("performance.capture");
    expect(formField("audit", "config.capture")).toBe("audit.capture");
    expect(formField("audit", "config.budgets.lcpMs")).toBe("audit.budgets.lcpMs");
    expect(formField("audit", "config.viewport")).toBe("audit.viewportWidth");
    expect(formField("heap", "config.capture")).toBe("heap.capture");
    expect(formField("heap", "config.budgets.maxDetachedDomNodes")).toBe("heap.budgets.maxDetachedDomNodes");
    expect(formField("mcp", "config.toolCalls.0.name")).toBe("mcp.toolCalls");
    expect(formField("llm", "config.jsonSchema")).toBe("llm.jsonSchemaText");
    expect(formField("webmcp", "config.capture")).toBe("webmcp.capture");
    expect(formField("webmcp", "config.expectedTools.0.name")).toBe("webmcp.expectedTools");
    expect(formField("http", "config.capture")).toBeUndefined();
    expect(formField("http", "config")).toBeUndefined();
  });
});
