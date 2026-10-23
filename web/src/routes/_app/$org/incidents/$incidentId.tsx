import { Link, createFileRoute } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import {
  BellRing,
  CheckCheck,
  CircleAlert,
  CircleCheck,
  Hand,
  MapPin,
  MessageSquare,
  Pencil,
  Siren,
  Sparkles,
  UserRound,
} from "lucide-react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { incidentQuery, keys, locationsQuery, membersQuery } from "#/api/queries";
import { InlineAlert, ActionError } from "#/components/app/inline-alert";
import { KeyValue } from "#/components/app/key-value";
import { DetailLayout, DetailMain, DetailRail, Page, PageHeader, Panel, Section } from "#/components/app/page";
import { PageSkeleton } from "#/components/app/skeletons";
import { KindIcon, SEVERITIES, StatusBadge, StatusDot, statusLabel } from "#/components/app/status";
import type { CheckKind, Severity, Tone } from "#/components/app/status";
import { Elapsed, Timestamp } from "#/components/app/time";
import { Timeline } from "#/components/app/timeline";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "#/components/ui/dialog";
import { Field, FieldDescription, FieldLabel } from "#/components/ui/field";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Spinner } from "#/components/ui/spinner";
import { Textarea } from "#/components/ui/textarea";

export const Route = createFileRoute("/_app/$org/incidents/$incidentId")({
  loader: async ({ context, params }) => {
    const [incident] = await Promise.all([
      context.queryClient.ensureQueryData(incidentQuery(params.org, params.incidentId)),
      context.queryClient.ensureQueryData(locationsQuery(params.org)),
      context.queryClient.ensureQueryData(membersQuery(params.org)),
    ]);
    return { crumb: incident.checkName ?? incident.title };
  },
  head: ({ loaderData }) => ({ meta: [{ title: `${loaderData?.crumb ?? "Incident"} incident · ferricheck` }] }),
  pendingComponent: () => <PageSkeleton template="detail" />,
  component: IncidentDetail,
});

type Event = Schemas["IncidentEvent"];

/** What each kind of event says on the timeline; some carry their detail in the verb. */
const EVENTS: Record<
  string,
  { icon: typeof CircleAlert; verb: (event: Event) => string; tone?: Tone; quiet?: boolean }
> = {
  opened: { icon: CircleAlert, verb: () => "opened the incident", tone: "bad" },
  location_failing: { icon: MapPin, verb: () => "saw another location start failing", tone: "bad" },
  escalated: { icon: Siren, verb: () => "escalated", tone: "bad" },
  reminded: { icon: BellRing, verb: () => "sent a reminder" },
  acknowledged: { icon: Hand, verb: () => "acknowledged", tone: "warn" },
  assigned: {
    icon: UserRound,
    verb: (event) => (event.body ? `assigned ${event.body}` : "unassigned the incident"),
    quiet: true,
  },
  severity: {
    icon: CircleAlert,
    verb: (event) => `set the severity to ${statusLabel(event.body).toLowerCase()}`,
    quiet: true,
  },
  renamed: { icon: Pencil, verb: () => "renamed the incident" },
  comment: { icon: MessageSquare, verb: () => "commented" },
  resolved: { icon: CircleCheck, verb: () => "resolved", tone: "ok" },
};

const UNASSIGNED = "none";

function ResolveDialog({
  open,
  onOpenChange,
  onResolve,
  pending,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onResolve: (note: string) => void;
  pending: boolean;
}) {
  const [note, setNote] = useState("");
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>Resolve this incident?</DialogTitle>
          <DialogDescription>
            Everyone who was alerted hears it is over. If the check is still failing, its next failure opens a new
            incident.
          </DialogDescription>
        </DialogHeader>
        <form
          method="post"
          onSubmit={(event) => {
            event.preventDefault();
            onResolve(note.trim());
          }}
        >
          <Field>
            <FieldLabel htmlFor="resolution">What fixed it</FieldLabel>
            <Textarea
              id="resolution"
              value={note}
              onChange={(event) => setNote(event.target.value)}
              placeholder="Rolled back the 14:02 deploy."
            />
            <FieldDescription>Optional. It goes on the timeline.</FieldDescription>
          </Field>
          <DialogFooter className="mt-6">
            <Button type="button" variant="outline" onClick={() => onOpenChange(false)}>
              Cancel
            </Button>
            <Button type="submit" disabled={pending}>
              {pending && <Spinner />}
              Resolve incident
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}

function IncidentDetail() {
  const { org, incidentId } = Route.useParams();
  const { data: incident } = useSuspenseQuery(incidentQuery(org, incidentId));
  const { data: locations } = useSuspenseQuery(locationsQuery(org));
  const { data: members } = useSuspenseQuery(membersQuery(org));
  const [comment, setComment] = useState("");
  const [resolving, setResolving] = useState(false);
  const params = { path: { org, id: incidentId } };
  const invalidates = [keys.incidents(org), keys.checks(org)];
  const acknowledge = useAction(() => unwrap(api.POST("/api/v1/orgs/{org}/incidents/{id}/acknowledge", { params })), {
    success: "Acknowledged; escalation and reminders stop",
    invalidates,
  });
  const resolve = useAction(
    (note: string) =>
      unwrap(api.POST("/api/v1/orgs/{org}/incidents/{id}/resolve", { params, body: { note: note || null } })),
    { success: "Resolved", invalidates, onSuccess: () => setResolving(false) },
  );
  const update = useAction(
    (body: Schemas["IncidentUpdate"]) => unwrap(api.PATCH("/api/v1/orgs/{org}/incidents/{id}", { params, body })),
    { invalidates },
  );
  const post = useAction(
    (body: string) => unwrap(api.POST("/api/v1/orgs/{org}/incidents/{id}/comments", { params, body: { body } })),
    { invalidates, onSuccess: () => setComment(""), inline: true },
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
          <StatusBadge key="severity" status={incident.severity} label={statusLabel(incident.severity)} />,
          incident.checkId ? (
            <Link
              key="check"
              to="/$org/checks/$checkId"
              params={{ org, checkId: incident.checkId }}
              className="inline-flex items-center gap-1.5 hover:text-foreground"
            >
              {incident.checkKind && <KindIcon kind={incident.checkKind as CheckKind} />} {incident.checkName}
            </Link>
          ) : (
            <span key="check">Opened by hand</span>
          ),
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
              <Button onClick={() => setResolving(true)}>
                <CheckCheck /> Resolve
              </Button>
            </>
          )
        }
      />
      <ResolveDialog
        open={resolving}
        onOpenChange={setResolving}
        onResolve={(note) => resolve.mutate(note)}
        pending={resolve.isPending}
      />

      <DetailLayout>
        <DetailMain>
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
                  const kind = EVENTS[event.kind] ?? {
                    icon: MessageSquare,
                    verb: () => event.kind.replaceAll("_", " "),
                  };
                  return {
                    id: event.id,
                    icon: kind.icon,
                    tone: kind.tone,
                    at: event.createdAt,
                    title: (
                      <>
                        <span className="font-medium">{event.author ?? "ferricheck"}</span>{" "}
                        <span className="text-muted-foreground">{kind.verb(event)}</span>
                      </>
                    ),
                    body:
                      (event.body && !kind.quiet) || event.runId ? (
                        <>
                          {event.body && !kind.quiet && <p className="whitespace-pre-wrap">{event.body}</p>}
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
                <ActionError action={post} title="Update not posted" />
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
        </DetailMain>

        <DetailRail>
          <Section id="ownership" title="Ownership">
            <Panel className="flex flex-col gap-4 p-4">
              <Field>
                <FieldLabel>Severity</FieldLabel>
                <Select
                  value={incident.severity}
                  onValueChange={(severity) => update.mutate({ severity: severity as Severity })}
                  disabled={update.isPending}
                >
                  <SelectTrigger aria-label="Severity">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    {SEVERITIES.map((s) => (
                      <SelectItem key={s.value} value={s.value}>
                        {s.label}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </Field>
              <Field>
                <FieldLabel>Assignee</FieldLabel>
                <Select
                  value={incident.assigneeId ?? UNASSIGNED}
                  onValueChange={(user) => update.mutate({ assigneeId: user === UNASSIGNED ? null : user })}
                  disabled={update.isPending}
                >
                  <SelectTrigger aria-label="Assignee">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value={UNASSIGNED}>Nobody</SelectItem>
                    {members.map((member) => (
                      <SelectItem key={member.userId} value={member.userId}>
                        {member.name}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </Field>
            </Panel>
          </Section>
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
                  ...(incident.checkId
                    ? [{ label: "Failing in", value: failing.length ? failing.join(", ") : "Nowhere now" }]
                    : []),
                  ...(incident.firstRunId
                    ? [{ label: "First failure", value: runLink(incident.firstRunId, "View run") }]
                    : []),
                  ...(incident.lastRunId
                    ? [{ label: "Latest run", value: runLink(incident.lastRunId, "View run") }]
                    : []),
                ]}
              />
            </Panel>
          </Section>
        </DetailRail>
      </DetailLayout>
    </Page>
  );
}
