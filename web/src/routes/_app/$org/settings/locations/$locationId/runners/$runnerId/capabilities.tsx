import { createFileRoute } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import type { Schemas } from "#/api/client";
import { runnerQuery } from "#/api/queries";
import type { Runner } from "#/api/queries";
import { PanelSkeleton, PanelToolbar, tabTitle } from "#/components/app/detail-tabs";
import { EmptyState } from "#/components/app/empty-state";
import { KeyValue } from "#/components/app/key-value";
import { Panel } from "#/components/app/page";

export const Route = createFileRoute("/_app/$org/settings/locations/$locationId/runners/$runnerId/capabilities")({
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Runner", "Capabilities") }] }),
  pendingComponent: () => <PanelSkeleton shape="panel" />,
  component: CapabilitiesTab,
});

function CapabilitiesTab() {
  const { org, locationId, runnerId } = Route.useParams();
  const { data: runner } = useSuspenseQuery(runnerQuery(org, locationId, runnerId));
  return <Capabilities runner={runner} />;
}

const BROWSERS: Record<string, string> = { chromium: "Chromium", firefox: "Firefox", webkit: "WebKit" };
const KINDS: Record<Schemas["JobKind"], string> = {
  run: "check runs",
  trial: "check tests",
  explore: "AI drafts",
  recording: "recordings",
  suite: "suites",
  session: "browser sessions",
};

function Capabilities({ runner }: { runner: Runner }) {
  const caps = runner.capabilities;
  if (!runner.version) {
    return (
      <Panel>
        <EmptyState
          variant="inline"
          title="Not known yet."
          description="A runner says what it can do each time it calls in."
        />
      </Panel>
    );
  }
  const missing = (["chromium", "firefox", "webkit"] as const).filter(
    (name) => !runner.browsers.some((browser) => browser.name === name),
  );
  return (
    <>
      <PanelToolbar description="What it said it can do when it last called in. Work it cannot run goes to another runner." />
      <Panel className="p-4">
        <KeyValue
          columns={2}
          items={[
            {
              label: "Runs",
              value: caps ? caps.kinds.map((kind) => KINDS[kind]).join(", ") : "Anything (an older runner)",
            },
            {
              label: "Browsers",
              value:
                runner.browsers.length > 0 ? (
                  <>
                    {runner.browsers.map((b) => `${BROWSERS[b.name] ?? b.name} ${b.version}`).join(", ")}
                    {missing.length > 0 && (
                      <span className="text-faint">
                        {" "}
                        ({missing.map((name) => BROWSERS[name]).join(", ")} not found)
                      </span>
                    )}
                  </>
                ) : caps && !caps.browsersProbed ? (
                  "Checking…"
                ) : (
                  "None found"
                ),
            },
            { label: "ferridriver", value: runner.ferridriverVersion ?? "Not found" },
            { label: "Platform", value: caps ? `${caps.os} ${caps.arch}` : "Unknown" },
            {
              label: "Isolation",
              value: caps?.isolation === "sandbox" ? "A sandbox per job" : "Processes on the runner",
            },
            {
              label: "Labels",
              value: caps?.labels?.length ? (
                <span className="font-mono type-meta">{caps.labels?.join(", ")}</span>
              ) : (
                "None"
              ),
            },
            {
              label: "Tunnels",
              value:
                runner.protocol >= 4 ? "Sends a job's traffic through its tunnel" : "No; tunnel jobs need protocol 4",
            },
            { label: "Protocol", value: runner.protocol },
          ]}
        />
      </Panel>
      {caps?.labels?.length ? (
        <p className="mt-3 type-meta text-faint">
          Labels come from <code className="font-mono">FERRICHECK_RUNNER_LABELS</code> on the runner.
        </p>
      ) : null}
    </>
  );
}
