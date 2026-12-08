import { Link, createFileRoute } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { Pencil } from "lucide-react";
import { checkQuery } from "#/api/queries";
import type { Check } from "#/api/queries";
import type { Schemas } from "#/api/client";
import { CodeBlock } from "#/components/app/code-block";
import { PanelSkeleton, PanelToolbar, tabTitle } from "#/components/app/detail-tabs";
import { KeyValue } from "#/components/app/key-value";
import { Panel } from "#/components/app/page";
import { size } from "#/components/app/run/common";
import { Button } from "#/components/ui/button";
import { interval, ms } from "#/lib/format";

export const Route = createFileRoute("/_app/$org/$project/checks/$checkId/_detail/definition")({
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Definition") }] }),
  pendingComponent: () => <PanelSkeleton shape="panel" />,
  component: DefinitionTab,
});

function DefinitionTab() {
  const { org, project, checkId } = Route.useParams();
  const { data: check } = useSuspenseQuery(checkQuery(org, project, checkId));
  return (
    <>
      <PanelToolbar
        description={
          <>
            What the check does, as saved in version {check.version}. The values it reads by name are the project's{" "}
            <Link to="/$org/$project/variables" params={{ org, project }} className="text-link hover:underline">
              variables and secrets
            </Link>
            .
          </>
        }
      >
        <Button variant="outline" size="sm" asChild>
          <Link to="/$org/$project/checks/$checkId/edit" params={{ org, project, checkId }}>
            <Pencil /> Edit definition
          </Link>
        </Button>
      </PanelToolbar>
      <Panel className="p-4">
        <Definition check={check} />
      </Panel>
    </>
  );
}

function AssertionList({ assertions }: { assertions: Schemas["Assertion"][] }) {
  if (assertions.length === 0) return null;
  return (
    <div>
      <div className="mb-1 type-label text-faint">Fails when any of these does not hold</div>
      <ul className="flex flex-col gap-1">
        {assertions.map((a, i) => (
          <li key={i} className="font-mono type-meta">
            {a.source.replaceAll("_", " ")} {a.property && <span className="text-muted-foreground">{a.property} </span>}
            {a.comparison.replaceAll("_", " ")} {a.target}
          </li>
        ))}
      </ul>
    </div>
  );
}

function Definition({ check }: { check: Check }) {
  switch (check.kind) {
    case "http":
      return (
        <div className="flex flex-col gap-4">
          <KeyValue
            columns={2}
            items={[
              {
                label: "Request",
                value: (
                  <span className="font-mono type-meta break-all">{`${check.config.method ?? "GET"} ${check.config.url}`}</span>
                ),
              },
              { label: "Timeout", value: ms(check.timeoutMs) },
            ]}
          />
          <AssertionList assertions={check.config.assertions ?? []} />
        </div>
      );
    case "tcp":
      return (
        <div className="flex flex-col gap-4">
          <KeyValue
            columns={2}
            items={[
              {
                label: "Address",
                value: <span className="font-mono type-meta">{`${check.config.host}:${check.config.port}`}</span>,
              },
              { label: "Timeout", value: ms(check.timeoutMs) },
              ...(check.config.send
                ? [
                    {
                      label: "Sends",
                      value: <span className="font-mono type-meta break-all">{check.config.send}</span>,
                    },
                  ]
                : []),
            ]}
          />
          <AssertionList assertions={check.config.assertions ?? []} />
        </div>
      );
    case "browser":
      return <CodeBlock code={check.config.script} language="typescript" label="Copy script" />;
    case "performance":
      return (
        <KeyValue
          columns={2}
          items={[
            { label: "Page", value: <span className="font-mono type-meta break-all">{check.config.url}</span> },
            { label: "Device", value: <span className="capitalize">{check.config.device ?? "desktop"}</span> },
            {
              label: "Budgets",
              value:
                (check.config.budgets ?? [])
                  .map((b) => `${b.metric.replace("_", " ").toUpperCase()} at most ${b.max}`)
                  .join(", ") || "None",
            },
          ]}
        />
      );
    case "dns":
      return (
        <div className="flex flex-col gap-4">
          <KeyValue
            columns={2}
            items={[
              {
                label: "Query",
                value: (
                  <span className="font-mono type-meta break-all">{`${check.config.recordType ?? "A"} ${check.config.name}`}</span>
                ),
              },
              {
                label: "Asks",
                value: check.config.nameserver ? (
                  <span className="font-mono type-meta">{check.config.nameserver}</span>
                ) : (
                  "The runner's resolver"
                ),
              },
            ]}
          />
          <AssertionList assertions={check.config.assertions ?? []} />
        </div>
      );
    case "ssl":
      return (
        <div className="flex flex-col gap-4">
          <KeyValue
            columns={2}
            items={[
              {
                label: "Server",
                value: (
                  <span className="font-mono type-meta">{`${check.config.host}:${check.config.port ?? 443}`}</span>
                ),
              },
              { label: "Verifies as", value: check.config.serverName ?? check.config.host },
            ]}
          />
          <AssertionList assertions={check.config.assertions ?? []} />
        </div>
      );
    case "accessibility": {
      const limits = check.config.maxViolations;
      const allowed = (["critical", "serious", "moderate", "minor"] as const)
        .filter((impact) => limits?.[impact] != null)
        .map((impact) => `${impact} at most ${limits?.[impact]}`)
        .join(", ");
      const quality = check.config.pageQuality;
      return (
        <KeyValue
          columns={2}
          items={[
            { label: "Page", value: <span className="font-mono type-meta break-all">{check.config.url}</span> },
            { label: "Device", value: check.config.device ?? "Desktop" },
            {
              label: "Standards",
              value: (check.config.tags ?? []).length > 0 ? (check.config.tags ?? []).join(", ") : "Every rule",
            },
            { label: "Violations allowed", value: allowed || "Any number" },
            ...((check.config.ignoreRules ?? []).length > 0
              ? [
                  {
                    label: "Ignores",
                    value: <span className="font-mono type-meta">{(check.config.ignoreRules ?? []).join(", ")}</span>,
                  },
                ]
              : []),
            ...(quality
              ? [
                  {
                    label: "Page quality",
                    value:
                      [
                        quality.seo != null && `SEO at least ${quality.seo}`,
                        quality.bestPractices != null && `best practices at least ${quality.bestPractices}`,
                      ]
                        .filter(Boolean)
                        .join(", ") || "Reported",
                  },
                ]
              : []),
          ]}
        />
      );
    }
    case "multistep":
      return (
        <ol className="flex flex-col gap-2">
          {check.config.steps.map((step, i) => (
            <li key={i} className="flex flex-col gap-0.5">
              <span>
                <span className="mr-2 text-faint tabular-nums">{i + 1}</span>
                {step.name}
              </span>
              <span className="pl-5 font-mono type-meta break-all text-muted-foreground">
                {`${step.method ?? "GET"} ${step.url}`}
                {(step.extract ?? []).length > 0 && `, sets ${(step.extract ?? []).map((e) => e.name).join(", ")}`}
              </span>
            </li>
          ))}
        </ol>
      );
    case "heartbeat":
      return check.pingUrl ? (
        <div className="flex flex-col gap-3">
          <p className="text-muted-foreground">
            Expected every {interval(check.config.periodSeconds)}, with {check.config.graceSeconds ?? 0} seconds grace.
            Ping this URL when your job succeeds, or <code className="font-mono type-meta">/fail</code> after it when it
            fails.
          </p>
          <CodeBlock code={`curl -fsS --retry 3 ${check.pingUrl}`} label="Copy command" />
        </div>
      ) : null;
    case "audit": {
      const cfg = check.config;
      const b = cfg.budgets;
      const scoreBudgets = [
        b?.performance != null && `Performance ≥ ${b.performance}`,
        b?.accessibility != null && `Accessibility ≥ ${b.accessibility}`,
        b?.bestPractices != null && `Best practices ≥ ${b.bestPractices}`,
        b?.seo != null && `SEO ≥ ${b.seo}`,
        b?.security != null && `Security ≥ ${b.security}`,
      ].filter(Boolean);
      const vitalBudgets = [
        b?.lcpMs != null && `LCP ≤ ${ms(b.lcpMs)}`,
        b?.fcpMs != null && `FCP ≤ ${ms(b.fcpMs)}`,
        b?.cls != null && `CLS ≤ ${b.cls}`,
        b?.tbtMs != null && `TBT ≤ ${ms(b.tbtMs)}`,
      ].filter(Boolean);
      const a11yCaps = [
        b?.maxCriticalA11y != null && `critical ≤ ${b.maxCriticalA11y}`,
        b?.maxSeriousA11y != null && `serious ≤ ${b.maxSeriousA11y}`,
      ].filter(Boolean);
      const extras = [
        cfg.includeCoverage && "JS/CSS coverage",
        cfg.includeSelectorStats && "CSS selector stats",
      ].filter(Boolean);
      return (
        <KeyValue
          columns={2}
          items={[
            { label: "Page", value: <span className="font-mono type-meta break-all">{cfg.url}</span> },
            { label: "Preset", value: <span className="capitalize">{cfg.preset ?? "mobile"}</span> },
            {
              label: "Categories",
              value:
                (cfg.categories ?? []).length > 0
                  ? (cfg.categories ?? []).map((cat) => cat.replaceAll("_", " ")).join(", ")
                  : "All five categories",
            },
            { label: "Score minimums", value: scoreBudgets.join(", ") || "Report only" },
            ...(vitalBudgets.length > 0 ? [{ label: "Web Vitals budgets", value: vitalBudgets.join(", ") }] : []),
            ...(a11yCaps.length > 0 ? [{ label: "Accessibility limits", value: a11yCaps.join(", ") }] : []),
            ...((b?.requireSecurityHeaders ?? []).length > 0
              ? [
                  {
                    label: "Required security headers",
                    value: <span className="font-mono type-meta">{(b?.requireSecurityHeaders ?? []).join(", ")}</span>,
                  },
                ]
              : []),
            ...(cfg.device || cfg.viewport
              ? [
                  {
                    label: "Browser",
                    value: [cfg.device, cfg.viewport && `${cfg.viewport.width}×${cfg.viewport.height}`]
                      .filter(Boolean)
                      .join(" · "),
                  },
                ]
              : []),
            ...(extras.length > 0 ? [{ label: "Diagnostics", value: extras.join(", ") }] : []),
          ]}
        />
      );
    }
    case "heap": {
      const cfg = check.config;
      const b = cfg.budgets;
      const budgets = [
        b?.maxRetainedGrowthBytes != null && `growth ≤ ${size(b.maxRetainedGrowthBytes)}`,
        b?.maxDetachedDomNodes != null && `detached DOM ≤ ${b.maxDetachedDomNodes}`,
        b?.maxDuplicateStringBytes != null && `duplicate strings ≤ ${size(b.maxDuplicateStringBytes)}`,
      ].filter(Boolean);
      return (
        <div className="flex flex-col gap-4">
          <KeyValue
            columns={2}
            items={[
              { label: "Page", value: <span className="font-mono type-meta break-all">{cfg.url}</span> },
              { label: "Iterations", value: String(cfg.iterations ?? 5) },
              { label: "Leak budgets", value: budgets.join(", ") || "Report only" },
              ...((b?.forbiddenGrowingClasses ?? []).length > 0
                ? [
                    {
                      label: "Forbidden growing classes",
                      value: (
                        <span className="font-mono type-meta">{(b?.forbiddenGrowingClasses ?? []).join(", ")}</span>
                      ),
                    },
                  ]
                : []),
              ...(cfg.device || cfg.viewport
                ? [
                    {
                      label: "Browser",
                      value: [cfg.device, cfg.viewport && `${cfg.viewport.width}×${cfg.viewport.height}`]
                        .filter(Boolean)
                        .join(" · "),
                    },
                  ]
                : []),
            ]}
          />
          {cfg.setupScript && (
            <div className="flex flex-col gap-1.5">
              <div className="type-label text-faint">Setup script</div>
              <CodeBlock code={cfg.setupScript} language="javascript" label="Copy setup script" />
            </div>
          )}
          <div className="flex flex-col gap-1.5">
            <div className="type-label text-faint">Action script</div>
            <CodeBlock code={cfg.actionScript} language="javascript" label="Copy action script" />
          </div>
        </div>
      );
    }
    case "mcp": {
      const cfg = check.config;
      const calls = cfg.toolCalls ?? [];
      return (
        <div className="flex flex-col gap-4">
          <KeyValue
            columns={2}
            items={[
              { label: "Endpoint", value: <span className="font-mono type-meta break-all">{cfg.url}</span> },
              { label: "OAuth discovery", value: cfg.oauthDiscovery ? "RFC 9728 enabled" : "Off" },
              {
                label: "Expected tools",
                value:
                  (cfg.expectedTools ?? []).length > 0 ? (
                    <span className="font-mono type-meta">{(cfg.expectedTools ?? []).join(", ")}</span>
                  ) : (
                    "Any"
                  ),
              },
              ...(cfg.expectedSchemaSha256
                ? [
                    {
                      label: "Pinned schema SHA-256",
                      value: <span className="font-mono type-meta break-all">{cfg.expectedSchemaSha256}</span>,
                    },
                  ]
                : []),
              ...(cfg.maxLatencyMs != null ? [{ label: "Max latency", value: ms(cfg.maxLatencyMs) }] : []),
              { label: "Timeout", value: ms(check.timeoutMs) },
            ]}
          />
          {calls.length > 0 && (
            <div>
              <div className="mb-1.5 type-label text-faint">Tool calls ({calls.length})</div>
              <ol className="flex flex-col gap-2">
                {calls.map((call, index) => (
                  <li key={index} className="flex flex-col gap-0.5">
                    <span className="font-mono type-meta">
                      <span className="mr-2 text-faint tabular-nums">{index + 1}</span>
                      {call.name}
                      {call.expectError && <span className="ml-2 text-muted-foreground">(expects error)</span>}
                    </span>
                    {(call.assertions ?? []).length > 0 && (
                      <div className="pl-5">
                        <AssertionList assertions={call.assertions ?? []} />
                      </div>
                    )}
                  </li>
                ))}
              </ol>
            </div>
          )}
        </div>
      );
    }
    case "llm": {
      const cfg = check.config;
      const formatLabel =
        cfg.providerFormat === "anthropic_messages"
          ? "Anthropic Messages"
          : cfg.providerFormat === "custom_json"
            ? "Custom JSON"
            : "OpenAI Chat Completions";
      const budgets = [
        cfg.maxTtftMs != null && `TTFT ≤ ${ms(cfg.maxTtftMs)}`,
        cfg.minTokensPerSec != null && `≥ ${cfg.minTokensPerSec} tok/s`,
        cfg.maxTotalMs != null && `total ≤ ${ms(cfg.maxTotalMs)}`,
      ].filter(Boolean);
      return (
        <div className="flex flex-col gap-4">
          <KeyValue
            columns={2}
            items={[
              { label: "Endpoint", value: <span className="font-mono type-meta break-all">{cfg.url}</span> },
              { label: "Format", value: formatLabel },
              ...(cfg.model
                ? [{ label: "Model", value: <span className="font-mono type-meta">{cfg.model}</span> }]
                : []),
              {
                label: "Streaming",
                value: cfg.stream === false ? "Off" : `SSE (stall timeout ${ms(cfg.streamStallMs ?? 15_000)})`,
              },
              { label: "Budgets", value: budgets.join(", ") || "None" },
              ...(cfg.maxTokens != null || cfg.temperature != null
                ? [
                    {
                      label: "Sampling",
                      value: [
                        cfg.maxTokens != null && `max ${cfg.maxTokens} tokens`,
                        cfg.temperature != null && `temperature ${cfg.temperature}`,
                      ]
                        .filter(Boolean)
                        .join(", "),
                    },
                  ]
                : []),
              ...((cfg.mustContain ?? []).length > 0
                ? [
                    {
                      label: "Must contain",
                      value: <span className="font-mono type-meta">{(cfg.mustContain ?? []).join(", ")}</span>,
                    },
                  ]
                : []),
              ...((cfg.mustNotContain ?? []).length > 0
                ? [
                    {
                      label: "Must not contain",
                      value: <span className="font-mono type-meta">{(cfg.mustNotContain ?? []).join(", ")}</span>,
                    },
                  ]
                : []),
            ]}
          />
          {cfg.system && (
            <div className="flex flex-col gap-1.5">
              <div className="type-label text-faint">System prompt</div>
              <CodeBlock code={cfg.system} wrap label="Copy system prompt" />
            </div>
          )}
          <div className="flex flex-col gap-1.5">
            <div className="type-label text-faint">
              {cfg.providerFormat === "custom_json" ? "JSON request payload" : "Prompt"}
            </div>
            <CodeBlock
              code={cfg.prompt ?? (cfg.messages?.length ? JSON.stringify(cfg.messages, null, 2) : "")}
              language={
                cfg.providerFormat === "custom_json" || (!cfg.prompt && cfg.messages?.length) ? "json" : undefined
              }
              wrap
              label="Copy prompt"
            />
          </div>
          {cfg.jsonSchema != null && (
            <div className="flex flex-col gap-1.5">
              <div className="type-label text-faint">JSON Schema contract</div>
              <CodeBlock code={JSON.stringify(cfg.jsonSchema, null, 2)} language="json" wrap label="Copy JSON Schema" />
            </div>
          )}
        </div>
      );
    }
    case "webmcp": {
      const cfg = check.config;
      const expected = cfg.expectedTools ?? [];
      const calls = cfg.toolCalls ?? [];
      return (
        <div className="flex flex-col gap-4">
          <KeyValue
            columns={2}
            items={[
              { label: "Page", value: <span className="font-mono type-meta break-all">{cfg.url}</span> },
              { label: "Frame scope", value: cfg.allFrames === false ? "Top frame only" : "All frames" },
              { label: "Unlisted tools", value: cfg.forbidUnlistedTools ? "Forbidden" : "Allowed" },
              { label: "Expected tools", value: expected.length > 0 ? String(expected.length) : "Any" },
            ]}
          />
          {expected.length > 0 && (
            <div>
              <div className="mb-1.5 type-label text-faint">Tool contract</div>
              <ul className="flex flex-col gap-1">
                {expected.map((tool, index) => {
                  const rules = [
                    tool.requiredReadOnly != null && `readOnly=${String(tool.requiredReadOnly)}`,
                    tool.requiredConsequential != null && `consequential=${String(tool.requiredConsequential)}`,
                    tool.expectedInputSchemaSha256 && `sha256=${tool.expectedInputSchemaSha256.slice(0, 12)}…`,
                  ].filter(Boolean);
                  return (
                    <li key={index} className="font-mono type-meta">
                      {tool.name}
                      {rules.length > 0 && <span className="ml-2 text-muted-foreground">({rules.join(", ")})</span>}
                    </li>
                  );
                })}
              </ul>
            </div>
          )}
          {calls.length > 0 && (
            <div>
              <div className="mb-1.5 type-label text-faint">Read-only tool calls ({calls.length})</div>
              <ol className="flex flex-col gap-2">
                {calls.map((call, index) => (
                  <li key={index} className="flex flex-col gap-0.5">
                    <span className="font-mono type-meta">
                      <span className="mr-2 text-faint tabular-nums">{index + 1}</span>
                      {call.name}
                      {call.expectError && <span className="ml-2 text-muted-foreground">(expects error)</span>}
                    </span>
                    {(call.assertions ?? []).length > 0 && (
                      <div className="pl-5">
                        <AssertionList assertions={call.assertions ?? []} />
                      </div>
                    )}
                  </li>
                ))}
              </ol>
            </div>
          )}
          {cfg.setupScript && (
            <div className="flex flex-col gap-1.5">
              <div className="type-label text-faint">Setup script</div>
              <CodeBlock code={cfg.setupScript} language="javascript" label="Copy setup script" />
            </div>
          )}
        </div>
      );
    }
  }
}
