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
  }
}
