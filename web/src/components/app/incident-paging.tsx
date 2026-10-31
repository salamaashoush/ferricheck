import { Link } from "@tanstack/react-router";
import { useQuery } from "@tanstack/react-query";
import type { Schemas } from "#/api/client";
import { incidentPagingQuery } from "#/api/queries";
import { DeliveryStatus } from "#/components/app/deliveries";
import { Panel, Section } from "#/components/app/page";
import { statusLabel } from "#/components/app/status";
import { Timestamp } from "#/components/app/time";

type Run = Schemas["PagingRun"];

/** Where a run is: paging next, held, stopped and why, or done. */
function RunState({ org, run }: { org: string; run: Run }) {
  const stopped = run.stopped;
  if (stopped) {
    const ref = `INC-${stopped.number}`;
    return (
      <span className="text-muted-foreground">
        Stopped: attached to{" "}
        {stopped.projectSlug ? (
          <Link
            to="/$org/$project/incidents/$incidentId"
            params={{ org, project: stopped.projectSlug, incidentId: stopped.incidentId }}
            className="text-link hover:underline"
          >
            {ref}
          </Link>
        ) : (
          ref
        )}
        , which pages for the outage
      </span>
    );
  }
  if (run.held) return <span className="text-warn-foreground">Held by a mute or maintenance window</span>;
  if (!run.dueAt) {
    return (
      <span className="text-muted-foreground">
        {run.nextStep >= run.steps ? "Paged every step" : "Stopped while acknowledged"}
      </span>
    );
  }
  return (
    <span className="text-muted-foreground">
      Next: {run.next.length > 0 ? run.next.join(", ") : "nobody reachable"} <Timestamp iso={run.dueAt} />
    </span>
  );
}

/**
 * The incident's Paging section: each route's escalation as it stands and
 * what reached whom. It lives in the incident's rail; the incident page
 * mounts it.
 */
export function IncidentPaging({ org, project, incident }: { org: string; project: string; incident: string }) {
  const paging = useQuery(incidentPagingQuery(org, project, incident));
  const data = paging.data;
  if (!data || (data.runs.length === 0 && data.deliveries.length === 0)) {
    return (
      <Section id="paging" title="Paging">
        <Panel className="p-4">
          <p className="type-meta text-muted-foreground">
            {paging.isPending ? "Loading…" : "No route covered this incident, so nobody was paged."}{" "}
            {!paging.isPending && (
              <Link to="/$org/$project/alerts" params={{ org, project }} className="text-link hover:underline">
                The project's routes
              </Link>
            )}
          </p>
        </Panel>
      </Section>
    );
  }
  return (
    <Section id="paging" title="Paging">
      <Panel className="flex flex-col divide-y">
        {data.runs.map((run) => (
          <div key={run.id} className="flex flex-col gap-0.5 px-4 py-3 type-meta">
            <span className="font-medium text-foreground">{run.policyName ?? "Straight to a channel"}</span>
            {run.policyName && (
              <span className="text-faint tabular-nums">
                Step {Math.min(run.nextStep + 1, run.steps)} of {run.steps}
                {run.repeat > 0 ? `, round ${run.round + 1} of ${run.repeat + 1}` : ""}
              </span>
            )}
            <RunState org={org} run={run} />
          </div>
        ))}
        {data.deliveries.length > 0 && (
          <ul aria-label="Deliveries" className="flex flex-col gap-2 px-4 py-3">
            {data.deliveries.slice(0, 8).map((delivery) => (
              <li key={delivery.id} className="flex min-w-0 items-center gap-2 type-meta">
                <DeliveryStatus status={delivery.status} />
                <span className="min-w-0 flex-1 truncate">
                  {delivery.destination}
                  <span className="text-faint">, {statusLabel(delivery.event).toLowerCase()}</span>
                </span>
                <Timestamp iso={delivery.createdAt} className="shrink-0 text-faint" />
              </li>
            ))}
          </ul>
        )}
      </Panel>
    </Section>
  );
}
