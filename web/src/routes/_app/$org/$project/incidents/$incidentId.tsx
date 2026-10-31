import { Link, createFileRoute } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import {
  BellOff,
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
import { incidentQuery, keys, locationNamesQuery, membersQuery } from "#/api/queries";
import { DialogField, FormDialog } from "#/components/app/dialog";
import { InlineAlert, ActionError } from "#/components/app/inline-alert";
import { InlineSelect } from "#/components/app/inline-select";
import { KeyValue } from "#/components/app/key-value";
import { IncidentPaging } from "#/components/app/incident-paging";
import { DetailLayout, DetailMain, DetailRail, Page, PageHeader, Panel, Section } from "#/components/app/page";
import { PageSkeleton } from "#/components/app/skeletons";
import { KindIcon, SEVERITIES, StatusBadge, StatusDot, statusLabel } from "#/components/app/status";
import type { CheckKind, Severity, Tone } from "#/components/app/status";
import { Elapsed, Timestamp } from "#/components/app/time";
import { Timeline } from "#/components/app/timeline";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";
import { Field, FieldLabel } from "#/components/ui/field";
import { InputGroup, InputGroupAddon, InputGroupButton, InputGroupTextarea } from "#/components/ui/input-group";
import { Spinner } from "#/components/ui/spinner";
import { Textarea } from "#/components/ui/textarea";
import { inProject } from "#/lib/moved";

export const Route = createFileRoute("/_app/$org/$project/incidents/$incidentId")({
  loader: async ({ context, params, location }) => {
    const [incident] = await Promise.all([
      inProject(context, location, params, { kind: "incident", id: params.incidentId }, () =>
        context.queryClient.ensureQueryData(incidentQuery(params.org, params.project, params.incidentId)),
      ),
      context.queryClient.ensureQueryData(locationNamesQuery(params.org)),
      context.queryClient.ensureQueryData(membersQuery(params.org)),
    ]);
    return { crumb: incident.title };
  },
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
  unacknowledged: { icon: Siren, verb: () => "reopened the incident", tone: "bad" },
  paged: { icon: BellRing, verb: () => "paged" },
  page_failed: { icon: BellOff, verb: () => "could not deliver a page", tone: "bad" },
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
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onResolve: (note: string) => Promise<unknown>;
}) {
  const [note, setNote] = useState("");
  return (
    <FormDialog
      open={open}
      onOpenChange={(next) => {
        onOpenChange(next);
        if (!next) setNote("");
      }}
      title="Resolve this incident?"
      description="Everyone who was alerted hears it is over. If the check is still failing, its next failure opens a new incident."
      submitLabel="Resolve incident"
      errorTitle="Incident not resolved"
      onSubmit={() => onResolve(note.trim())}
    >
      <Field>
        <FieldLabel htmlFor="resolution">What fixed it</FieldLabel>
        <DialogField name="note" description="Optional. It goes on the timeline.">
          {(error) => (
            <Textarea
              id="resolution"
              value={note}
              onChange={(event) => setNote(event.target.value)}
              placeholder="Rolled back the 14:02 deploy."
              aria-invalid={Boolean(error) || undefined}
            />
          )}
        </DialogField>
      </Field>
    </FormDialog>
  );
}

function IncidentDetail() {
  const { org, project, incidentId } = Route.useParams();
  const { data: incident } = useSuspenseQuery(incidentQuery(org, project, incidentId));
  const { data: locations } = useSuspenseQuery(locationNamesQuery(org));
  const { data: members } = useSuspenseQuery(membersQuery(org));
  const [comment, setComment] = useState("");
  const [resolving, setResolving] = useState(false);
  const params = { path: { org, project, id: incidentId } };
  const invalidates = [keys.incidents(org), keys.checks(org)];
  const acknowledge = useAction(
    () => unwrap(api.POST("/api/v1/orgs/{org}/projects/{project}/incidents/{id}/acknowledge", { params })),
    {
      success: "Acknowledged; escalation and reminders stop",
      invalidates,
    },
  );
  const resolve = useAction(
    (note: string) =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/projects/{project}/incidents/{id}/resolve", {
          params,
          body: { note: note || null },
        }),
      ),
    { success: "Resolved", invalidates, inline: true },
  );
  const memberName = (id: string | null | undefined) => members.find((member) => member.userId === id)?.name;
  const setSeverity = useAction(
    (severity: Severity) =>
      unwrap(api.PATCH("/api/v1/orgs/{org}/projects/{project}/incidents/{id}", { params, body: { severity } })),
    { success: (saved) => `Severity set to ${statusLabel(saved.severity).toLowerCase()}`, invalidates },
  );
  const assign = useAction(
    (assigneeId: string | null) =>
      unwrap(api.PATCH("/api/v1/orgs/{org}/projects/{project}/incidents/{id}", { params, body: { assigneeId } })),
    {
      success: (saved) => (saved.assigneeId ? `Assigned to ${memberName(saved.assigneeId) ?? "them"}` : "Unassigned"),
      invalidates,
    },
  );
  const post = useAction(
    (body: string) =>
      unwrap(api.POST("/api/v1/orgs/{org}/projects/{project}/incidents/{id}/comments", { params, body: { body } })),
    { invalidates, onSuccess: () => setComment(""), inline: true },
  );
  const failing = incident.failingLocations.map((id) => locations.find((l) => l.id === id)?.name ?? "Control plane");
  const open = incident.status !== "resolved";
  const runLink = (runId: string, label: string) => (
    <Link
      to="/$org/$project/runs/$runId"
      params={{ org, project, runId }}
      className="font-medium text-link hover:underline"
    >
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
          incident.checkId ? (
            <Link
              key="check"
              to="/$org/$project/checks/$checkId"
              params={{ org, project, checkId: incident.checkId }}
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
      <ResolveDialog open={resolving} onOpenChange={setResolving} onResolve={(note) => resolve.mutateAsync(note)} />

      <DetailLayout>
        <DetailMain>
          {incident.cause && (
            <InlineAlert tone="info" title="Likely cause" className="mb-8">
              <Sparkles className="mr-1 inline size-3.5 align-[-2px]" aria-hidden />
              {incident.cause}
            </InlineAlert>
          )}
          <Section id="timeline" title="Timeline">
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
              className="mt-6 flex flex-col gap-2"
              onSubmit={(event) => {
                event.preventDefault();
                if (comment.trim()) post.mutate(comment);
              }}
            >
              <ActionError action={post} title="Update not posted" />
              <InputGroup>
                <InputGroupTextarea
                  aria-label="Update"
                  placeholder="Add an update for your team"
                  rows={2}
                  className="min-h-16"
                  value={comment}
                  onChange={(e) => setComment(e.target.value)}
                  onKeyDown={(e) => {
                    if (e.key === "Enter" && (e.metaKey || e.ctrlKey)) {
                      e.preventDefault();
                      e.currentTarget.form?.requestSubmit();
                    }
                  }}
                />
                <InputGroupAddon align="block-end" className="justify-between">
                  <span className="type-meta font-normal text-faint">Posts to the timeline. ⌘ Enter sends.</span>
                  <InputGroupButton
                    type="submit"
                    size="sm"
                    variant="outline"
                    disabled={!comment.trim() || post.isPending}
                    aria-busy={post.isPending || undefined}
                  >
                    {post.isPending && <Spinner />}
                    Comment
                  </InputGroupButton>
                </InputGroupAddon>
              </InputGroup>
            </form>
          </Section>
        </DetailMain>

        <DetailRail>
          <Section id="ownership" title="Ownership">
            <Panel className="p-4">
              <KeyValue
                items={[
                  {
                    label: "Severity",
                    value: (
                      <InlineSelect
                        label="Severity"
                        value={incident.severity}
                        options={SEVERITIES.map((s) => ({
                          ...s,
                          icon: <StatusDot status={s.value} />,
                        }))}
                        onChange={(severity) => setSeverity.mutate(severity as Severity)}
                        pending={setSeverity.isPending}
                      />
                    ),
                  },
                  {
                    label: "Assignee",
                    value: (
                      <InlineSelect
                        label="Assignee"
                        value={incident.assigneeId ?? UNASSIGNED}
                        options={[
                          { value: UNASSIGNED, label: "Nobody" },
                          ...members.map((member) => ({ value: member.userId, label: member.name })),
                        ]}
                        onChange={(user) => assign.mutate(user === UNASSIGNED ? null : user)}
                        pending={assign.isPending}
                      />
                    ),
                  },
                ]}
              />
            </Panel>
          </Section>
          <IncidentPaging org={org} project={project} incident={incident.id} />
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
                  {
                    label: "Announced by",
                    value: (
                      <Link to="/$org/$project/alerts" params={{ org, project }} className="text-link hover:underline">
                        The project's alert routes
                      </Link>
                    ),
                  },
                ]}
              />
            </Panel>
          </Section>
        </DetailRail>
      </DetailLayout>
    </Page>
  );
}
