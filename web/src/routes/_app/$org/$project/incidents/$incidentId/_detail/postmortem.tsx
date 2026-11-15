import { Link, createFileRoute } from "@tanstack/react-router";
import { useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { Plus, Send, Trash2 } from "lucide-react";
import { api, unwrap, unwrapItems } from "#/api/client";
import type { Schemas } from "#/api/client";
import { incidentQuery, keys, postmortemQuery, projectAccessQuery } from "#/api/queries";
import { PanelSkeleton, PanelToolbar, tabTitle } from "#/components/app/detail-tabs";
import { ConfirmDialog, DialogField, FormDialog } from "#/components/app/dialog";
import { Due, FollowUpState } from "#/components/app/follow-ups";
import { LeaveGuard } from "#/components/app/form-page";
import { ActionError, InlineAlert } from "#/components/app/inline-alert";
import { Panel, Section } from "#/components/app/page";
import { statusLabel } from "#/components/app/status";
import { Timestamp } from "#/components/app/time";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";
import { Field, FieldDescription, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Spinner } from "#/components/ui/spinner";
import { Textarea } from "#/components/ui/textarea";
import { incidentRef } from "#/lib/incidents";
import { EVENTS } from "../-incident";

export const Route = createFileRoute("/_app/$org/$project/incidents/$incidentId/_detail/postmortem")({
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Postmortem") }] }),
  loader: ({ context, params }) =>
    context.queryClient.ensureQueryData(postmortemQuery(params.org, params.project, params.incidentId)),
  pendingComponent: () => <PanelSkeleton shape="panel" />,
  component: PostmortemTab,
});

type Saved = Exclude<Schemas["PostmortemState"], "none">;

const STATES: { value: Saved; label: string }[] = [
  { value: "draft", label: "Draft" },
  { value: "in_review", label: "In review" },
  { value: "completed", label: "Completed" },
];

const NOBODY = "none";

function AddFollowUp({
  org,
  project,
  incident,
  open,
  onOpenChange,
}: {
  org: string;
  project: string;
  incident: string;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const queryClient = useQueryClient();
  const { data: access } = useSuspenseQuery(projectAccessQuery(org, project));
  const people = access.people.filter((person) => person.role && !person.suspended);
  const [title, setTitle] = useState("");
  const [owner, setOwner] = useState(NOBODY);
  const [due, setDue] = useState("");
  const [link, setLink] = useState("");
  return (
    <FormDialog
      open={open}
      onOpenChange={(next) => {
        onOpenChange(next);
        if (!next) {
          setTitle("");
          setOwner(NOBODY);
          setDue("");
          setLink("");
        }
      }}
      title="Add a follow-up"
      description="Something the team will change because of this incident."
      submitLabel="Add follow-up"
      errorTitle="Follow-up not added"
      submitDisabled={!title.trim()}
      onSubmit={async () => {
        await unwrapItems(
          api.POST("/api/v1/orgs/{org}/projects/{project}/incidents/{id}/follow-ups", {
            params: { path: { org, project, id: incident } },
            body: {
              title: title.trim(),
              ownerId: owner === NOBODY ? null : owner,
              dueOn: due || null,
              link: link.trim() || null,
            },
          }),
        );
        await Promise.all([
          queryClient.invalidateQueries({ queryKey: keys.incidents(org) }),
          queryClient.invalidateQueries({ queryKey: [...keys.org(org), "follow-ups"] }),
        ]);
      }}
    >
      <Field>
        <FieldLabel htmlFor="follow-up-title">What changes</FieldLabel>
        <DialogField name="title">
          {(error) => (
            <Input
              id="follow-up-title"
              value={title}
              onChange={(event) => setTitle(event.target.value)}
              placeholder="Alert when the acquirer's error rate passes 2%"
              aria-invalid={Boolean(error) || undefined}
            />
          )}
        </DialogField>
      </Field>
      <div className="grid gap-4 sm:grid-cols-2">
        <Field>
          <FieldLabel>Owner</FieldLabel>
          <Select value={owner} onValueChange={setOwner}>
            <SelectTrigger aria-label="Owner">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value={NOBODY}>Nobody yet</SelectItem>
              {people.map((person) => (
                <SelectItem key={person.userId} value={person.userId}>
                  {person.name}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </Field>
        <Field>
          <FieldLabel htmlFor="follow-up-due">Due</FieldLabel>
          <DialogField name="dueOn">
            {(error) => (
              <Input
                id="follow-up-due"
                value={due}
                onChange={(event) => setDue(event.target.value)}
                placeholder="2026-11-30"
                aria-invalid={Boolean(error) || undefined}
              />
            )}
          </DialogField>
          <FieldDescription>As year-month-day.</FieldDescription>
        </Field>
      </div>
      <Field>
        <FieldLabel htmlFor="follow-up-link">Tracked at</FieldLabel>
        <DialogField name="link" description="Optional. The issue elsewhere that tracks it.">
          {(error) => (
            <Input
              id="follow-up-link"
              value={link}
              onChange={(event) => setLink(event.target.value)}
              placeholder="https://issues.example.com/OPS-12"
              aria-invalid={Boolean(error) || undefined}
            />
          )}
        </DialogField>
      </Field>
    </FormDialog>
  );
}

function PostmortemTab() {
  const { org, project, incidentId } = Route.useParams();
  const { data: incident } = useSuspenseQuery(incidentQuery(org, project, incidentId));
  const { data: postmortem } = useSuspenseQuery(postmortemQuery(org, project, incidentId));
  const edit = incident.can.includes("edit");
  const publishable = incident.can.includes("publish") && postmortem.reports.length > 0;
  const [body, setBody] = useState(postmortem.body);
  const [publicBody, setPublicBody] = useState(postmortem.publicBody);
  const [state, setState] = useState<Saved>(postmortem.state === "none" ? "draft" : postmortem.state);
  const [adding, setAdding] = useState(false);
  const completed = postmortem.state === "completed";
  const dirty =
    body !== postmortem.body ||
    publicBody !== postmortem.publicBody ||
    (postmortem.state !== "none" && state !== postmortem.state);
  const invalidates = [keys.incidents(org), [...keys.org(org), "follow-ups"], [...keys.org(org), "status-pages"]];
  const save = useAction(
    (next: Saved) =>
      unwrap(
        api.PUT("/api/v1/orgs/{org}/projects/{project}/incidents/{id}/postmortem", {
          params: { path: { org, project, id: incidentId } },
          body: { body, state: next, publicBody },
        }),
      ),
    {
      success: (saved) => (saved.state === "completed" ? "Postmortem completed" : "Postmortem saved"),
      invalidates,
      inline: true,
      onSuccess: (saved) => {
        setState(saved.state === "none" ? "draft" : saved.state);
      },
    },
  );
  const publish = useAction(
    () =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/projects/{project}/incidents/{id}/postmortem/publish", {
          params: { path: { org, project, id: incidentId } },
          body: { notify: true },
        }),
      ),
    { success: "Published on the status pages", invalidates, inline: true },
  );
  const remove = useAction(
    (followUp: Schemas["FollowUp"]) =>
      unwrap(
        api.DELETE("/api/v1/orgs/{org}/projects/{project}/incidents/{id}/follow-ups/{follow_up}", {
          params: { path: { org, project, id: incidentId, follow_up: followUp.id } },
        }),
      ),
    { success: (_, f) => `${f.title} removed`, invalidates },
  );
  const locked = completed && state === "completed";
  return (
    <>
      <LeaveGuard
        shouldBlock={() => dirty && !save.isPending}
        description="The postmortem has changes that have not been saved."
      />
      <PanelToolbar
        description={
          postmortem.state === "none"
            ? "Nobody has started one. The template holds the sections most teams write."
            : `${statusLabel(postmortem.state)}${postmortem.author ? `, by ${postmortem.author}` : ""}${
                postmortem.updatedAt ? ", saved " : ""
              }`
        }
      >
        {postmortem.updatedAt && (
          <Timestamp iso={postmortem.updatedAt} className="-ml-2 hidden text-muted-foreground sm:inline" />
        )}
        {edit && (
          <>
            <Select value={state} onValueChange={(value) => setState(value as Saved)}>
              <SelectTrigger size="sm" aria-label="Postmortem state" className="w-36">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {STATES.map((option) => (
                  <SelectItem key={option.value} value={option.value}>
                    {option.label}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
            <Button
              size="sm"
              onClick={() => save.mutate(state)}
              disabled={save.isPending || locked || (!dirty && postmortem.state !== "none")}
            >
              {save.isPending && <Spinner />}
              {postmortem.state === "none" ? "Start postmortem" : "Save"}
            </Button>
          </>
        )}
      </PanelToolbar>
      <ActionError action={save} title="Postmortem not saved" />
      {incident.parentId && (
        <InlineAlert tone="info" title="Written up with the incident it is part of" className="mb-6">
          {incident.parent ? (
            <>
              <Link
                to="/$org/$project/incidents/$incidentId/postmortem"
                params={{ org, project: incident.parent.projectSlug, incidentId: incident.parent.id }}
                className="font-medium text-link hover:underline"
              >
                {incidentRef(incident.parent)}'s postmortem
              </Link>{" "}
              covers this one; write here only what is particular to it.
            </>
          ) : (
            "Its parent, in a project you do not reach, has the postmortem covering this one."
          )}
        </InlineAlert>
      )}
      {incident.attached.length > 0 && (
        <InlineAlert tone="info" title="It covers the attached incidents" className="mb-6">
          {incident.attached.map((child) => `${incidentRef(child)} ${child.title}`).join(", ")}.
        </InlineAlert>
      )}
      <div className="grid gap-6 lg:grid-cols-2">
        <Section id="key-events" title="Key events">
          <Panel className="p-4">
            {postmortem.keyEvents.length === 0 ? (
              <p className="text-muted-foreground">Star events on the timeline to list them here.</p>
            ) : (
              <ol className="flex flex-col gap-2">
                {postmortem.keyEvents.map((event) => (
                  <li key={event.id} className="grid grid-cols-[96px_1fr] gap-3">
                    <Timestamp iso={event.createdAt} className="type-meta text-faint" />
                    <span className="min-w-0">
                      <span className="font-medium">{event.author ?? "ferricheck"}</span>{" "}
                      <span className="text-muted-foreground">
                        {EVENTS[event.kind]?.verb({ ...event, runId: null, key: true }) ??
                          event.kind.replaceAll("_", " ")}
                      </span>
                    </span>
                  </li>
                ))}
              </ol>
            )}
          </Panel>
        </Section>
        <Section
          id="follow-ups"
          title="Follow-ups"
          actions={
            edit && (
              <Button size="sm" variant="outline" onClick={() => setAdding(true)}>
                <Plus /> Add follow-up
              </Button>
            )
          }
        >
          <Panel className="divide-y">
            {postmortem.followUps.length === 0 ? (
              <p className="p-4 text-muted-foreground">What will the team change? Each gets an owner and a date.</p>
            ) : (
              postmortem.followUps.map((followUp) => (
                <div key={followUp.id} className="flex items-center gap-3 px-4 py-2">
                  <span className="flex min-w-0 flex-1 flex-col">
                    <span className="truncate font-medium">{followUp.title}</span>
                    <span className="type-meta text-muted-foreground">
                      {followUp.owner ?? "Nobody"} · <Due followUp={followUp} />
                    </span>
                  </span>
                  <span className="w-32">
                    <FollowUpState org={org} followUp={followUp} editable={edit} />
                  </span>
                  {edit && (
                    <ConfirmDialog
                      title={`Remove ${followUp.title}?`}
                      description="It leaves the postmortem and the Follow-ups list."
                      action="Remove follow-up"
                      onConfirm={() => remove.mutateAsync(followUp)}
                    >
                      <Button variant="ghost" size="icon-sm" aria-label={`Remove ${followUp.title}`}>
                        <Trash2 />
                      </Button>
                    </ConfirmDialog>
                  )}
                </div>
              ))
            )}
          </Panel>
        </Section>
      </div>
      <Section id="document" title="Postmortem">
        <Textarea
          aria-label="Postmortem"
          value={body}
          onChange={(event) => setBody(event.target.value)}
          readOnly={!edit || locked}
          rows={20}
          className="font-mono"
        />
        {locked && edit && (
          <p className="mt-2 type-meta text-muted-foreground">
            Completed. Set it back to draft or in review to change it.
          </p>
        )}
      </Section>
      <Section
        id="public"
        title="Public postmortem"
        description="A short account for customers, shown under the incident's status reports. The document above stays internal."
        actions={
          publishable && (
            <Button
              size="sm"
              variant="outline"
              onClick={() => publish.mutate(undefined)}
              disabled={publish.isPending || dirty || !postmortem.publicBody.trim()}
            >
              <Send /> Publish to status pages
            </Button>
          )
        }
      >
        <ActionError action={publish} title="Not published" />
        <Textarea
          aria-label="Public postmortem"
          value={publicBody}
          onChange={(event) => setPublicBody(event.target.value)}
          readOnly={!edit || locked}
          rows={5}
          placeholder="Our card acquirer failed for 40 minutes. We now fail over to a second provider automatically."
        />
        {postmortem.reports.length > 0 && (
          <ul className="mt-2 flex flex-wrap gap-x-4 type-meta text-muted-foreground">
            {postmortem.reports.map((report) => (
              <li key={report.reportId}>
                {report.pageTitle}:{" "}
                {report.publishedAt ? (
                  <>
                    published <Timestamp iso={report.publishedAt} />
                  </>
                ) : (
                  "not published"
                )}
              </li>
            ))}
          </ul>
        )}
        {incident.can.includes("publish") && postmortem.reports.length === 0 && (
          <p className="mt-2 type-meta text-muted-foreground">
            Publish a status report about the incident first; the public postmortem goes under it.
          </p>
        )}
        {dirty && publishable && <p className="mt-2 type-meta text-muted-foreground">Save first, then publish.</p>}
      </Section>
      {edit && <AddFollowUp org={org} project={project} incident={incidentId} open={adding} onOpenChange={setAdding} />}
    </>
  );
}
