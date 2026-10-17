import { Link, createFileRoute } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { CheckCheck, CircleAlert, CircleCheck, Hand, MapPin, MessageSquare, Sparkles } from "lucide-react";
import { api, unwrap } from "#/api/client";
import { incidentQuery, keys, locationsQuery } from "#/api/queries";
import { InlineAlert } from "#/components/app/inline-alert";
import { KeyValue } from "#/components/app/key-value";
import { Page, PageHeader, Panel, Section } from "#/components/app/page";
import { PageSkeleton } from "#/components/app/skeletons";
import { KindIcon, StatusBadge, StatusDot } from "#/components/app/status";
import type { CheckKind, Tone } from "#/components/app/status";
import { Elapsed, Timestamp } from "#/components/app/time";
import { Timeline } from "#/components/app/timeline";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";
import { Spinner } from "#/components/ui/spinner";
import { Textarea } from "#/components/ui/textarea";

export const Route = createFileRoute("/_app/$org/incidents/$incidentId")({
  loader: async ({ context, params }) => {
    const [incident] = await Promise.all([
      context.queryClient.ensureQueryData(incidentQuery(params.org, params.incidentId)),
      context.queryClient.ensureQueryData(locationsQuery(params.org)),
    ]);
    return { crumb: incident.checkName };
  },
  head: ({ loaderData }) => ({ meta: [{ title: `${loaderData?.crumb ?? "Incident"} incident · ferricheck` }] }),
  pendingComponent: () => <PageSkeleton template="detail" />,
  component: IncidentDetail,
});

const EVENTS: Record<string, { icon: typeof CircleAlert; verb: string; tone?: Tone }> = {
  opened: { icon: CircleAlert, verb: "opened the incident", tone: "bad" },
  location_failing: { icon: MapPin, verb: "saw another location start failing", tone: "bad" },
  acknowledged: { icon: Hand, verb: "acknowledged", tone: "warn" },
  comment: { icon: MessageSquare, verb: "commented" },
  resolved: { icon: CircleCheck, verb: "resolved", tone: "ok" },
};

function IncidentDetail() {
  const { org, incidentId } = Route.useParams();
  const { data: incident } = useSuspenseQuery(incidentQuery(org, incidentId));
  const { data: locations } = useSuspenseQuery(locationsQuery(org));
  const [comment, setComment] = useState("");
  const params = { path: { org, id: incidentId } };
  const invalidates = [keys.incidents(org), keys.checks(org)];
  const acknowledge = useAction(() => unwrap(api.POST("/api/v1/orgs/{org}/incidents/{id}/acknowledge", { params })), {
    success: "Acknowledged; your team and PagerDuty know",
    invalidates,
  });
  const resolve = useAction(() => unwrap(api.POST("/api/v1/orgs/{org}/incidents/{id}/resolve", { params, body: {} })), {
    success: "Resolved",
    invalidates,
  });
  const post = useAction(
    (body: string) => unwrap(api.POST("/api/v1/orgs/{org}/incidents/{id}/comments", { params, body: { body } })),
    { invalidates, onSuccess: () => setComment("") },
  );
  const failing = incident.failingLocations.map((id) => locations.find((l) => l.id === id)?.name ?? "Control plane");
  const open = incident.status !== "resolved";
  const runLink = (runId: string, label: string) => (
    <Link to="/$org/runs/$runId" params={{ org, runId }} className="font-medium text-link hover:underline">
      {label}
    </Link>
  );

  return (
    <Page>
      <PageHeader
        lead={<StatusDot status={incident.status} className="size-2.5" />}
        title={incident.title}
        meta={[
          <StatusBadge key="status" status={incident.status} />,
          <Link
            key="check"
            to="/$org/checks/$checkId"
            params={{ org, checkId: incident.checkId }}
            className="inline-flex items-center gap-1.5 hover:text-foreground"
          >
            <KindIcon kind={incident.checkKind as CheckKind} /> {incident.checkName}
          </Link>,
          <span key="for">
            {open ? "Ongoing for" : "Lasted"} <Elapsed from={incident.openedAt} to={incident.resolvedAt} />
          </span>,
        ]}
        actions={
          open && (
            <>
              {incident.status === "open" && (
                <Button
                  variant="outline"
                  onClick={() => acknowledge.mutate(undefined)}
                  disabled={acknowledge.isPending}
                >
                  <Hand /> Acknowledge
                </Button>
              )}
              <Button onClick={() => resolve.mutate(undefined)} disabled={resolve.isPending}>
                <CheckCheck /> Resolve
              </Button>
            </>
          )
        }
      />

      <div className="grid grid-cols-1 gap-x-10 gap-y-8 lg:grid-cols-[minmax(0,1fr)_280px]">
        <div className="min-w-0">
          {incident.cause && (
            <InlineAlert tone="info" title="Likely cause" className="mb-8">
              <Sparkles className="mr-1 inline size-3.5 align-[-2px]" aria-hidden />
              {incident.cause}
            </InlineAlert>
          )}
          <Section id="timeline" title="Timeline">
            <Panel className="p-4">
              <Timeline
                events={incident.events.map((event) => {
                  const kind = EVENTS[event.kind] ?? { icon: MessageSquare, verb: event.kind.replaceAll("_", " ") };
                  return {
                    id: event.id,
                    icon: kind.icon,
                    tone: kind.tone,
                    at: event.createdAt,
                    title: (
                      <>
                        <span className="font-medium">{event.author ?? "ferricheck"}</span>{" "}
                        <span className="text-muted-foreground">{kind.verb}</span>
                      </>
                    ),
                    body:
                      event.body || event.runId ? (
                        <>
                          {event.body && <p className="whitespace-pre-wrap">{event.body}</p>}
                          {event.runId && <div className="mt-1 type-body">{runLink(event.runId, "View run")}</div>}
                        </>
                      ) : undefined,
                  };
                })}
              />
              <form
                method="post"
                className="mt-6 flex flex-col gap-2 border-t pt-4"
                onSubmit={(event) => {
                  event.preventDefault();
                  if (comment.trim()) post.mutate(comment);
                }}
              >
                <Textarea
                  aria-label="Update"
                  placeholder="Add an update for your team"
                  value={comment}
                  onChange={(e) => setComment(e.target.value)}
                />
                <Button type="submit" size="sm" className="self-end" disabled={!comment.trim() || post.isPending}>
                  {post.isPending && <Spinner />}
                  Comment
                </Button>
              </form>
            </Panel>
          </Section>
        </div>

        <aside aria-label="Details">
          <Section id="details" title="Details">
            <Panel className="p-4">
              <KeyValue
                items={[
                  { label: "Opened", value: <Timestamp iso={incident.openedAt} absolute /> },
                  ...(incident.acknowledgedAt
                    ? [
                        {
                          label: "Acknowledged",
                          value: (
                            <>
                              <Timestamp iso={incident.acknowledgedAt} absolute />
                              {incident.acknowledgedBy && (
                                <div className="text-muted-foreground">by {incident.acknowledgedBy}</div>
                              )}
                            </>
                          ),
                        },
                      ]
                    : []),
                  ...(incident.resolvedAt
                    ? [{ label: "Resolved", value: <Timestamp iso={incident.resolvedAt} absolute /> }]
                    : []),
                  { label: "Failing in", value: failing.length ? failing.join(", ") : "Nowhere now" },
                  { label: "First failure", value: runLink(incident.firstRunId, "View run") },
                  { label: "Latest run", value: runLink(incident.lastRunId, "View run") },
                ]}
              />
            </Panel>
          </Section>
        </aside>
      </div>
    </Page>
  );
}
