import { Link, createFileRoute } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import type { ReactNode } from "react";
import {
  BellRing,
  CheckCheck,
  CircleAlert,
  CircleCheck,
  Hand,
  MapPin,
  MapPinCheck,
  MessageSquare,
  MoreHorizontal,
  Pencil,
  Siren,
  Sparkles,
  UserRound,
} from "lucide-react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { incidentQuery, keys, locationNamesQuery, projectAccessQuery } from "#/api/queries";
import { DialogField, FormDialog } from "#/components/app/dialog";
import { InlineAlert, ActionError } from "#/components/app/inline-alert";
import { InlineSelect } from "#/components/app/inline-select";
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
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "#/components/ui/dropdown-menu";
import { Field, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { InputGroup, InputGroupAddon, InputGroupButton, InputGroupTextarea } from "#/components/ui/input-group";
import { RadioGroup, RadioGroupItem } from "#/components/ui/radio-group";
import { Spinner } from "#/components/ui/spinner";
import { Textarea } from "#/components/ui/textarea";
import { incidentRef, incidentState } from "#/lib/incidents";
import { inProject } from "#/lib/moved";

export const Route = createFileRoute("/_app/$org/$project/incidents/$incidentId")({
  loader: async ({ context, params, location }) => {
    const [incident] = await Promise.all([
      inProject(context, location, params, { kind: "incident", id: params.incidentId }, () =>
        context.queryClient.ensureQueryData(incidentQuery(params.org, params.project, params.incidentId)),
      ),
      context.queryClient.ensureQueryData(locationNamesQuery(params.org)),
      context.queryClient.ensureQueryData(projectAccessQuery(params.org, params.project)),
    ]);
    return { crumb: `${incidentRef(incident)} ${incident.title}` };
  },
  pendingComponent: () => <PageSkeleton template="detail" />,
  component: IncidentDetail,
});

type Incident = Schemas["IncidentDetail"];
type Event = Schemas["IncidentEvent"];
type Resolution = Schemas["Resolution"];

/**
 * What each kind of event says on the timeline; some carry their detail in
 * the verb. A new kind is one entry here.
 */
const EVENTS: Record<
  string,
  { icon: typeof CircleAlert; verb: (event: Event) => string; tone?: Tone; quiet?: boolean }
> = {
  opened: { icon: CircleAlert, verb: () => "opened the incident", tone: "bad" },
  location_failing: { icon: MapPin, verb: () => "saw another location start failing", tone: "bad" },
  location_recovered: { icon: MapPinCheck, verb: () => "saw a location recover", tone: "ok" },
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
  renamed: { icon: Pencil, verb: (event) => `renamed the incident to ${event.body}`, quiet: true },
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
  onResolve: (resolution: Resolution, note: string) => Promise<unknown>;
}) {
  const [note, setNote] = useState("");
  const [resolution, setResolution] = useState<Resolution>("fixed");
  return (
    <FormDialog
      open={open}
      onOpenChange={(next) => {
        onOpenChange(next);
        if (!next) {
          setNote("");
          setResolution("fixed");
        }
      }}
      title="Resolve this incident?"
      description="Everyone who was alerted hears it is over. If the check is still failing, its next failure opens a new incident."
      submitLabel="Resolve incident"
      errorTitle="Incident not resolved"
      onSubmit={() => onResolve(resolution, note.trim())}
    >
      <RadioGroup
        aria-label="How it ended"
        value={resolution}
        onValueChange={(value) => setResolution(value as Resolution)}
      >
        <label className="flex cursor-pointer items-start gap-3">
          <RadioGroupItem value="fixed" className="mt-0.5" />
          <span className="flex flex-col gap-0.5">
            <span className="font-medium">Fixed</span>
            <span className="text-muted-foreground">Something was wrong and it is fixed now.</span>
          </span>
        </label>
        <label className="flex cursor-pointer items-start gap-3">
          <RadioGroupItem value="not_an_incident" className="mt-0.5" />
          <span className="flex flex-col gap-0.5">
            <span className="font-medium">Not an incident</span>
            <span className="text-muted-foreground">A false alarm, left out of incident counts and times.</span>
          </span>
        </label>
      </RadioGroup>
      <Field>
        <FieldLabel htmlFor="resolution">{resolution === "fixed" ? "What fixed it" : "Why it was not one"}</FieldLabel>
        <DialogField name="note" description="Optional. It goes on the timeline.">
          {(error) => (
            <Textarea
              id="resolution"
              value={note}
              onChange={(event) => setNote(event.target.value)}
              placeholder={
                resolution === "fixed" ? "Rolled back the 14:02 deploy." : "The check's test account had expired."
              }
              aria-invalid={Boolean(error) || undefined}
            />
          )}
        </DialogField>
      </Field>
    </FormDialog>
  );
}

function RenameDialog({
  incident,
  open,
  onOpenChange,
  onRename,
}: {
  incident: Incident;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onRename: (title: string) => Promise<unknown>;
}) {
  const [title, setTitle] = useState(incident.title);
  return (
    <FormDialog
      open={open}
      onOpenChange={(next) => {
        onOpenChange(next);
        if (!next) setTitle(incident.title);
      }}
      size="sm"
      title={`Rename ${incidentRef(incident)}`}
      submitLabel="Rename"
      errorTitle="Not renamed"
      submitDisabled={!title.trim() || title.trim() === incident.title}
      onSubmit={() => onRename(title.trim())}
    >
      <Field>
        <FieldLabel htmlFor="incident-title">Title</FieldLabel>
        <DialogField name="title">
          {(error) => (
            <Input
              id="incident-title"
              value={title}
              onChange={(event) => setTitle(event.target.value)}
              autoComplete="off"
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
  const { data: access } = useSuspenseQuery(projectAccessQuery(org, project));
  const [comment, setComment] = useState("");
  const [resolving, setResolving] = useState(false);
  const [renaming, setRenaming] = useState(false);
  const can = (action: Schemas["IncidentAction"]) => incident.can.includes(action);
  const params = { path: { org, project, id: incidentId } };
  const invalidates = [keys.incidents(org), keys.checks(org)];
  const acknowledge = useAction(
    () => unwrap(api.POST("/api/v1/orgs/{org}/projects/{project}/incidents/{id}/acknowledge", { params })),
    { success: "Acknowledged; escalation and reminders stop", invalidates },
  );
  const resolve = useAction(
    ({ resolution, note }: { resolution: Resolution; note: string }) =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/projects/{project}/incidents/{id}/resolve", {
          params,
          body: { resolution, note: note || null },
        }),
      ),
    { success: "Resolved", invalidates, inline: true },
  );
  const rename = useAction(
    (title: string) =>
      unwrap(api.PATCH("/api/v1/orgs/{org}/projects/{project}/incidents/{id}", { params, body: { title } })),
    { success: "Renamed", invalidates, inline: true },
  );
  const setSeverity = useAction(
    (severity: Severity) =>
      unwrap(api.PATCH("/api/v1/orgs/{org}/projects/{project}/incidents/{id}", { params, body: { severity } })),
    { success: (saved) => `Severity set to ${statusLabel(saved.severity).toLowerCase()}`, invalidates },
  );
  const assign = useAction(
    (assigneeId: string | null) =>
      unwrap(api.PATCH("/api/v1/orgs/{org}/projects/{project}/incidents/{id}", { params, body: { assigneeId } })),
    { success: (saved) => (saved.assignee ? `Assigned to ${saved.assignee}` : "Unassigned"), invalidates },
  );
  const post = useAction(
    (body: string) =>
      unwrap(api.POST("/api/v1/orgs/{org}/projects/{project}/incidents/{id}/comments", { params, body: { body } })),
    { invalidates, onSuccess: () => setComment(""), inline: true },
  );
  const people = access.people.filter((person) => person.role && !person.suspended);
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

  // The rail is a list of sections, so each concern adds one entry.
  const rail: { id: string; title: string; content: ReactNode }[] = [
    {
      id: "ownership",
      title: "Ownership",
      content: (
        <Panel className="p-4">
          <KeyValue
            items={[
              {
                label: "Severity",
                value: (
                  <InlineSelect
                    label="Severity"
                    value={incident.severity}
                    options={SEVERITIES.map((s) => ({ ...s, icon: <StatusDot status={s.value} /> }))}
                    onChange={(severity) => setSeverity.mutate(severity as Severity)}
                    pending={setSeverity.isPending}
                    disabled={!can("edit")}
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
                      ...people.map((person) => ({ value: person.userId, label: person.name })),
                      ...(incident.assigneeId && !people.some((person) => person.userId === incident.assigneeId)
                        ? [{ value: incident.assigneeId, label: incident.assignee ?? "Someone" }]
                        : []),
                    ]}
                    onChange={(user) => assign.mutate(user === UNASSIGNED ? null : user)}
                    pending={assign.isPending}
                    disabled={!can("edit")}
                  />
                ),
              },
            ]}
          />
        </Panel>
      ),
    },
    {
      id: "details",
      title: "Details",
      content: (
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
                ? [
                    {
                      label: incident.resolution === "not_an_incident" ? "Not an incident" : "Resolved",
                      value: <Timestamp iso={incident.resolvedAt} absolute />,
                    },
                  ]
                : []),
              ...(incident.checkId
                ? [{ label: "Failing in", value: failing.length ? failing.join(", ") : "Nowhere now" }]
                : []),
              ...(incident.firstRunId
                ? [{ label: "First failure", value: runLink(incident.firstRunId, "View run") }]
                : []),
              ...(incident.lastRunId ? [{ label: "Latest run", value: runLink(incident.lastRunId, "View run") }] : []),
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
      ),
    },
  ];

  return (
    <Page>
      <PageHeader
        lead={<StatusDot status={incidentState(incident)} className="size-2.5" />}
        title={incident.title}
        meta={[
          <span key="ref" className="font-medium tabular-nums">
            {incidentRef(incident)}
          </span>,
          <StatusBadge key="status" status={incidentState(incident)} />,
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
          <>
            {can("acknowledge") && (
              <Button variant="outline" onClick={() => acknowledge.mutate(undefined)} disabled={acknowledge.isPending}>
                <Hand /> Acknowledge
              </Button>
            )}
            {can("resolve") && (
              <Button onClick={() => setResolving(true)}>
                <CheckCheck /> Resolve
              </Button>
            )}
            {can("edit") && (
              <DropdownMenu>
                <DropdownMenuTrigger asChild>
                  <Button variant="outline" size="icon" aria-label="More actions">
                    <MoreHorizontal />
                  </Button>
                </DropdownMenuTrigger>
                <DropdownMenuContent align="end">
                  <DropdownMenuItem onSelect={() => setRenaming(true)}>
                    <Pencil /> Rename…
                  </DropdownMenuItem>
                </DropdownMenuContent>
              </DropdownMenu>
            )}
          </>
        }
      />
      <ResolveDialog
        open={resolving}
        onOpenChange={setResolving}
        onResolve={(resolution, note) => resolve.mutateAsync({ resolution, note })}
      />
      <RenameDialog
        key={incident.title}
        incident={incident}
        open={renaming}
        onOpenChange={setRenaming}
        onRename={(title) => rename.mutateAsync(title)}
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
            {can("comment") && (
              <form
                method="post"
                className="mt-6 flex flex-col gap-2"
                onSubmit={(event) => {
                  event.preventDefault();
                  if (comment.trim()) post.mutate(comment);
                }}
              >
                <ActionError action={post} title="Comment not posted" />
                <InputGroup>
                  <InputGroupTextarea
                    aria-label="Comment"
                    placeholder="Add a comment for your team"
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
                    <span className="type-meta font-normal text-faint">Comments stay internal. ⌘ Enter sends.</span>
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
            )}
          </Section>
        </DetailMain>

        <DetailRail>
          {rail.map((section) => (
            <Section key={section.id} id={section.id} title={section.title}>
              {section.content}
            </Section>
          ))}
        </DetailRail>
      </DetailLayout>
    </Page>
  );
}
