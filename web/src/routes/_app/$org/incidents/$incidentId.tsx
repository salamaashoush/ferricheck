import { Link, createFileRoute } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { CheckCheck, CircleAlert, CircleCheck, Hand, MapPin, MessageSquare, Sparkles } from "lucide-react";
import { api, unwrap } from "#/api/client";
import { incidentQuery, keys, locationsQuery } from "#/api/queries";
import { Page, PageHeader } from "#/components/app/page";
import { StatusBadge } from "#/components/app/status";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "#/components/ui/card";
import { Textarea } from "#/components/ui/textarea";
import { ago, duration, when } from "#/lib/format";

export const Route = createFileRoute("/_app/$org/incidents/$incidentId")({
  loader: ({ context, params }) =>
    Promise.all([
      context.queryClient.ensureQueryData(incidentQuery(params.org, params.incidentId)),
      context.queryClient.ensureQueryData(locationsQuery(params.org)),
    ]),
  head: () => ({ meta: [{ title: "Incident · ferricheck" }] }),
  component: IncidentDetail,
});

const EVENT_ICON = {
  opened: CircleAlert,
  location_failing: MapPin,
  acknowledged: Hand,
  comment: MessageSquare,
  resolved: CircleCheck,
} as const;

const EVENT_TEXT: Record<string, string> = {
  opened: "Opened",
  location_failing: "Another location started failing",
  acknowledged: "Acknowledged",
  comment: "Commented",
  resolved: "Resolved",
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

  return (
    <Page className="max-w-4xl">
      <PageHeader
        title={incident.title}
        description={
          <span className="flex flex-wrap items-center gap-2">
            <StatusBadge status={incident.status} />
            <Link to="/$org/checks/$checkId" params={{ org, checkId: incident.checkId }} className="hover:underline">
              {incident.checkName}
            </Link>
            · opened {when(incident.openedAt)} · {open ? "ongoing for" : "lasted"}{" "}
            {duration(incident.openedAt, incident.resolvedAt)}
          </span>
        }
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
      <div className="flex flex-col gap-4">
        {incident.cause && (
          <Card className="border-primary/30">
            <CardHeader>
              <CardTitle className="flex items-center gap-2 text-base">
                <Sparkles className="size-4" /> Likely cause
              </CardTitle>
            </CardHeader>
            <CardContent className="text-sm">{incident.cause}</CardContent>
          </Card>
        )}
        <div className="grid gap-4 md:grid-cols-3">
          <Card className="py-4">
            <CardContent className="px-4 text-sm">
              <div className="text-muted-foreground">Failing in</div>
              <div className="font-medium">{failing.length ? failing.join(", ") : "nowhere now"}</div>
            </CardContent>
          </Card>
          <Card className="py-4">
            <CardContent className="px-4 text-sm">
              <div className="text-muted-foreground">First failure</div>
              <Link
                to="/$org/runs/$runId"
                params={{ org, runId: incident.firstRunId }}
                className="font-medium hover:underline"
              >
                View run
              </Link>
            </CardContent>
          </Card>
          <Card className="py-4">
            <CardContent className="px-4 text-sm">
              <div className="text-muted-foreground">Latest run</div>
              <Link
                to="/$org/runs/$runId"
                params={{ org, runId: incident.lastRunId }}
                className="font-medium hover:underline"
              >
                View run
              </Link>
            </CardContent>
          </Card>
        </div>
        <Card>
          <CardHeader>
            <CardTitle className="text-base">Timeline</CardTitle>
          </CardHeader>
          <CardContent>
            <ol className="relative flex flex-col gap-5 border-l pl-6">
              {incident.events.map((event) => {
                const Icon = EVENT_ICON[event.kind as keyof typeof EVENT_ICON] ?? MessageSquare;
                return (
                  <li key={event.id} className="relative">
                    <span className="absolute top-0.5 -left-[34px] flex size-5 items-center justify-center rounded-full border bg-background">
                      <Icon className="size-3" />
                    </span>
                    <div className="text-sm">
                      <span className="font-medium">{event.author ?? "ferricheck"}</span>{" "}
                      <span className="text-muted-foreground">
                        {EVENT_TEXT[event.kind]?.toLowerCase() ?? event.kind} · {ago(event.createdAt)}
                      </span>
                    </div>
                    {event.body && <p className="mt-1 text-sm whitespace-pre-wrap">{event.body}</p>}
                    {event.runId && (
                      <Link
                        to="/$org/runs/$runId"
                        params={{ org, runId: event.runId }}
                        className="text-xs text-muted-foreground hover:underline"
                      >
                        View run
                      </Link>
                    )}
                  </li>
                );
              })}
            </ol>
            <form
              method="post"
              className="mt-6 flex flex-col gap-2"
              onSubmit={(event) => {
                event.preventDefault();
                if (comment.trim()) post.mutate(comment);
              }}
            >
              <Textarea
                placeholder="Add an update for your team"
                value={comment}
                onChange={(e) => setComment(e.target.value)}
              />
              <Button
                type="submit"
                variant="secondary"
                className="self-end"
                disabled={!comment.trim() || post.isPending}
              >
                Comment
              </Button>
            </form>
          </CardContent>
        </Card>
      </div>
    </Page>
  );
}
