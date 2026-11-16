import { Link } from "@tanstack/react-router";
import { useQuery } from "@tanstack/react-query";
import { Sparkles } from "lucide-react";
import { api, unwrap } from "#/api/client";
import { incidentAgentRunsQuery, keys } from "#/api/queries";
import { Panel, Section } from "#/components/app/page";
import { StatusBadge } from "#/components/app/status";
import { Timestamp } from "#/components/app/time";
import { useAction } from "#/hooks/use-action";
import { useRights } from "#/hooks/use-rights";
import { Button } from "#/components/ui/button";
import { Skeleton } from "#/components/ui/skeleton";
import { STOPPED, isOver, usd } from "#/lib/agent";

const CATEGORY: Record<string, string> = {
  app_regression: "The application broke",
  check_drift: "The check no longer matches the site",
  network: "A network or provider problem",
  flaky: "A flaky failure",
  unknown: "Not yet known",
};

/** The incident agent's latest run on an incident: what it found, what waits on a person, and a way to start one. */
export function IncidentAgent({
  org,
  project,
  incident,
  open,
}: {
  org: string;
  project: string;
  incident: string;
  open: boolean;
}) {
  const runs = useQuery(incidentAgentRunsQuery(org, project, incident));
  const rights = useRights(org);
  const start = useAction(
    () =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/projects/{project}/incidents/{id}/agent", {
          params: { path: { org, project, id: incident } },
        }),
      ),
    { invalidates: [keys.agentRuns(org)], success: "The agent is on it" },
  );
  const latest = runs.data?.items[0];
  const working = latest && !isOver(latest);
  const findings = (latest?.result as { findings?: { category?: string; confidence?: number } } | null | undefined)
    ?.findings;
  const may = open && !working && rights.project(project, "incidents.respond");
  return (
    <Section id="agent" title="Agent">
      <Panel className="flex flex-col gap-3 p-4">
        {runs.isPending ? (
          <Skeleton className="h-10 w-full" />
        ) : latest ? (
          <div className="flex flex-col gap-1.5">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <StatusBadge status={latest.status} label={latest.status === "running" ? "Investigating" : undefined} />
              <span className="type-meta text-muted-foreground tabular-nums">{usd(latest.used.costMicros)}</span>
            </div>
            {findings?.category && (
              <p className="font-medium">
                {CATEGORY[findings.category] ?? findings.category}
                <span className="font-normal text-muted-foreground">
                  {" "}
                  ({Math.round((findings.confidence ?? 0) * 100)}% sure)
                </span>
              </p>
            )}
            {latest.summary && <p className="type-prose text-muted-foreground">{latest.summary}</p>}
            {!latest.summary && isOver(latest) && latest.stopReason && (
              <p className="text-muted-foreground">{STOPPED[latest.stopReason] ?? latest.stopReason}</p>
            )}
            {latest.pendingActions > 0 && (
              <p className="text-warn-foreground">
                {latest.pendingActions === 1
                  ? "1 proposal waits for you"
                  : `${latest.pendingActions} proposals wait for you`}
              </p>
            )}
            <span className="flex flex-wrap items-center gap-x-2 type-meta text-muted-foreground">
              <Timestamp iso={latest.createdAt} />
              <Link
                to="/$org/$project/agent-runs/$runId"
                params={{ org, project, runId: latest.id }}
                className="text-link hover:underline"
              >
                {working ? "Watch it work" : "View the run"}
              </Link>
            </span>
          </div>
        ) : (
          <p className="text-muted-foreground">
            The agent reads the failing runs, retries the check, compares what changed and posts its findings here.
          </p>
        )}
        {may && (
          <Button
            variant="outline"
            size="sm"
            className="self-start"
            onClick={() => start.mutate(undefined)}
            disabled={start.isPending}
          >
            <Sparkles /> {latest ? "Investigate again" : "Investigate with the agent"}
          </Button>
        )}
      </Panel>
    </Section>
  );
}
