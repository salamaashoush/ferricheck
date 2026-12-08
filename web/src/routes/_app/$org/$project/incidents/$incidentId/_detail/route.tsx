import { Link, Outlet, createFileRoute } from "@tanstack/react-router";
import { useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { Fragment, useState } from "react";
import type { ReactNode } from "react";
import { CheckCheck, Hand, Link2, Link2Off, Megaphone, MoreHorizontal, Pencil, Sparkles } from "lucide-react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { incidentQuery, keys, locationNamesQuery, projectAccessQuery, statusPagesQuery } from "#/api/queries";
import { DetailTabs } from "#/components/app/detail-tabs";
import { IncidentChangeEventsStrip } from "#/components/app/charts/change-events-markers";
import { InlineAlert } from "#/components/app/inline-alert";
import { IncidentAgent } from "#/components/app/incident-agent";
import { IncidentPaging } from "#/components/app/incident-paging";
import { InlineSelect } from "#/components/app/inline-select";
import { KeyValue } from "#/components/app/key-value";
import { DetailLayout, DetailMain, DetailRail, Page, PageHeader, Panel, Section } from "#/components/app/page";
import { ShareButton } from "#/components/app/share-dialog";
import { PageSkeleton } from "#/components/app/skeletons";
import { CoveringSloPills } from "#/components/app/slos";
import { StatStrip } from "#/components/app/stat";
import { KindIcon, SEVERITIES, StatusBadge, StatusDot, statusLabel } from "#/components/app/status";
import type { CheckKind, Severity } from "#/components/app/status";
import { NewReportDialog, ReportLink } from "#/components/app/status-reports";
import { Elapsed, Timestamp } from "#/components/app/time";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "#/components/ui/dropdown-menu";
import { duration } from "#/lib/format";
import { incidentRef, incidentState } from "#/lib/incidents";
import { AttachDialog, RenameDialog, ResolveDialog, openReports } from "../-incident";
import type { Resolution } from "../-incident";

export const Route = createFileRoute("/_app/$org/$project/incidents/$incidentId/_detail")({
  loader: async ({ context, params }) => {
    await Promise.all([
      context.queryClient.ensureQueryData(incidentQuery(params.org, params.project, params.incidentId)),
      context.queryClient.ensureQueryData(locationNamesQuery(params.org)),
      context.queryClient.ensureQueryData(projectAccessQuery(params.org, params.project)),
    ]);
  },
  pendingComponent: () => <PageSkeleton template="detail" />,
  component: IncidentDetail,
});

const UNASSIGNED = "none";

function IncidentDetail() {
  const { org, project, incidentId } = Route.useParams();
  const queryClient = useQueryClient();
  const { data: incident } = useSuspenseQuery(incidentQuery(org, project, incidentId));
  const { data: locations } = useSuspenseQuery(locationNamesQuery(org));
  const { data: access } = useSuspenseQuery(projectAccessQuery(org, project));
  const can = (action: Schemas["IncidentAction"]) => incident.can.includes(action);
  const pages = useSuspenseQuery(statusPagesQuery(org)).data;
  const preferred = useSuspenseQuery(statusPagesQuery(org, [project])).data;
  const [resolving, setResolving] = useState(false);
  const [renaming, setRenaming] = useState(false);
  const [publishing, setPublishing] = useState(false);
  const [attaching, setAttaching] = useState(false);
  const params = { path: { org, project, id: incidentId } };
  const invalidates = [keys.incidents(org), keys.checks(org), [...keys.org(org), "status-pages"]];
  const acknowledge = useAction(
    () => unwrap(api.POST("/api/v1/orgs/{org}/projects/{project}/incidents/{id}/acknowledge", { params })),
    { success: "Acknowledged; escalation and reminders stop", invalidates },
  );
  const resolve = useAction(
    async ({ resolution, note, report }: { resolution: Resolution; note: string; report: string | null }) => {
      const resolved = await unwrap(
        api.POST("/api/v1/orgs/{org}/projects/{project}/incidents/{id}/resolve", {
          params,
          body: { resolution, note: note || null },
        }),
      );
      if (report !== null) {
        for (const open of openReports(incident)) {
          await unwrap(
            api.POST("/api/v1/orgs/{org}/status-pages/{id}/reports/{report}/updates", {
              params: {
                path: { org, id: open.pageId, report: open.reportId },
              },
              body: { state: "resolved", message: report, notify: true },
            }),
          );
        }
      }
      return resolved;
    },
    { success: "Resolved", invalidates, inline: true },
  );
  const rename = useAction(
    (title: string) =>
      unwrap(
        api.PATCH("/api/v1/orgs/{org}/projects/{project}/incidents/{id}", {
          params,
          body: { title },
        }),
      ),
    { success: "Incident renamed", invalidates, inline: true },
  );
  const setSeverity = useAction(
    (severity: Severity) =>
      unwrap(
        api.PATCH("/api/v1/orgs/{org}/projects/{project}/incidents/{id}", {
          params,
          body: { severity },
        }),
      ),
    {
      success: (saved) => `Severity set to ${statusLabel(saved.severity).toLowerCase()}`,
      invalidates,
    },
  );
  const assign = useAction(
    (assigneeId: string | null) =>
      unwrap(
        api.PATCH("/api/v1/orgs/{org}/projects/{project}/incidents/{id}", {
          params,
          body: { assigneeId },
        }),
      ),
    {
      success: (saved) => (saved.assignee ? `Assigned to ${saved.assignee}` : "Unassigned"),
      invalidates,
    },
  );
  const setParent = (parentId: string | null) =>
    unwrap(
      api.PATCH("/api/v1/orgs/{org}/projects/{project}/incidents/{id}", {
        params,
        body: { parentId },
      }),
    );
  const attach = useAction(setParent, {
    success: (saved) => `Attached to INC-${saved.parentNumber}; it stops paging`,
    invalidates,
    inline: true,
  });
  const detach = useAction(() => setParent(null), {
    success: "Detached",
    invalidates,
  });
  const people = access.people.filter((person) => person.role && !person.suspended);
  const failing = incident.failingLocations.map((id) => locations.find((l) => l.id === id)?.name ?? "Control plane");
  const open = incident.status !== "resolved";
  const publishable = [...preferred, ...pages.filter((p) => !preferred.some((q) => q.id === p.id))];
  const canPublish = can("publish") && publishable.length > 0;
  const runLink = (runId: string, label: string) => (
    <Link
      to="/$org/$project/runs/$runId"
      params={{ org, project, runId }}
      className="font-medium text-link hover:underline"
    >
      {label}
    </Link>
  );
  const tabParams = { org, project, incidentId };
  const relatedLink = (related: Schemas["RelatedIncident"]) => (
    <Link
      to="/$org/$project/incidents/$incidentId"
      params={{ org, project: related.projectSlug, incidentId: related.id }}
      className="flex min-w-0 items-center gap-2 hover:text-foreground"
    >
      <StatusDot status={related.status} />
      <span className="font-medium tabular-nums">{incidentRef(related)}</span>
      <span className="min-w-0 truncate text-link">{related.title}</span>
    </Link>
  );

  // The rail is a list of sections, so each concern adds one entry; one that
  // renders its own section gives `section` instead of a title and content.
  const rail: ({ id: string; title: string; content: ReactNode } | { id: string; section: ReactNode })[] = [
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
                    options={SEVERITIES.map((s) => ({
                      ...s,
                      icon: <StatusDot status={s.value} />,
                    }))}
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
                      ...people.map((person) => ({
                        value: person.userId,
                        label: person.name,
                      })),
                      ...(incident.assigneeId && !people.some((person) => person.userId === incident.assigneeId)
                        ? [
                            {
                              value: incident.assigneeId,
                              label: incident.assignee ?? "Someone",
                            },
                          ]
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
      id: "status-pages",
      title: "Status pages",
      content: (
        <Panel className="flex flex-col gap-3 p-4">
          {incident.reports.length === 0 ? (
            <p className="text-muted-foreground">Your users have not been told on a status page.</p>
          ) : (
            <ul className="flex flex-col gap-2">
              {incident.reports.map((report) => (
                <li key={report.reportId} className="flex min-w-0 flex-col">
                  <ReportLink
                    org={org}
                    page={report.pageId}
                    report={report.reportId}
                    className="truncate font-medium text-link hover:underline"
                  >
                    {report.pageTitle}
                  </ReportLink>
                  <span className="flex items-center gap-2 type-meta text-muted-foreground">
                    {report.draft ? (
                      <StatusBadge status="draft" label="Draft" tone="warn" />
                    ) : (
                      <StatusBadge status={report.state} />
                    )}
                    <Timestamp iso={report.updatedAt} />
                  </span>
                </li>
              ))}
            </ul>
          )}
          {canPublish && (
            <Button variant="outline" size="sm" className="self-start" onClick={() => setPublishing(true)}>
              <Megaphone /> {incident.reports.length ? "Publish to another page" : "Publish to a status page"}
            </Button>
          )}
        </Panel>
      ),
    },
    ...(incident.attached.length > 0
      ? [
          {
            id: "attached",
            title: `Attached incidents (${incident.childCount})`,
            content: (
              <Panel className="flex flex-col gap-2 p-4">
                <ul className="flex flex-col gap-2">
                  {incident.attached.map((child) => (
                    <li key={child.id}>{relatedLink(child)}</li>
                  ))}
                </ul>
                {incident.childCount > incident.attached.length && (
                  <p className="type-meta text-muted-foreground">
                    And {incident.childCount - incident.attached.length} in projects you do not reach.
                  </p>
                )}
              </Panel>
            ),
          },
        ]
      : []),
    {
      id: "agent",
      section: (
        <IncidentAgent org={org} project={project} incident={incident.id} open={incident.status !== "resolved"} />
      ),
    },
    {
      id: "paging",
      section: <IncidentPaging org={org} project={project} incident={incident.id} />,
    },
    {
      id: "details",
      title: "Details",
      content: (
        <Panel className="p-4">
          <KeyValue
            items={[
              {
                label: "Opened",
                value: <Timestamp iso={incident.openedAt} absolute />,
              },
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
                ? [
                    {
                      label: "Failing in",
                      value: failing.length ? failing.join(", ") : "Nowhere now",
                    },
                  ]
                : []),
              ...(incident.firstRunId
                ? [
                    {
                      label: "First failure",
                      value: runLink(incident.firstRunId, "View run"),
                    },
                  ]
                : []),
              ...(incident.lastRunId
                ? [
                    {
                      label: "Latest run",
                      value: runLink(incident.lastRunId, "View run"),
                    },
                  ]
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
      ),
    },
  ];

  const acknowledgedAfter = incident.acknowledgedAt
    ? duration(incident.openedAt, incident.acknowledgedAt)
    : open
      ? "Not yet"
      : "Never";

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
          ...(incident.parentId
            ? [
                incident.parent ? (
                  <Link
                    key="parent"
                    to="/$org/$project/incidents/$incidentId"
                    params={{
                      org,
                      project: incident.parent.projectSlug,
                      incidentId: incident.parent.id,
                    }}
                    className="inline-flex items-center gap-1.5 hover:text-foreground"
                  >
                    <Link2 className="size-3.5" aria-hidden /> Attached to {incidentRef(incident.parent)}
                  </Link>
                ) : (
                  <span key="parent">Attached to an incident in another project</span>
                ),
              ]
            : []),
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
        ]}
        actions={
          <>
            <ShareButton org={org} project={project} kind="incident" objectId={incidentId} />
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
            {(can("edit") || canPublish || can("attach")) && (
              <DropdownMenu>
                <DropdownMenuTrigger asChild>
                  <Button variant="outline" size="icon" aria-label="More actions">
                    <MoreHorizontal />
                  </Button>
                </DropdownMenuTrigger>
                <DropdownMenuContent align="end">
                  {can("edit") && (
                    <DropdownMenuItem onSelect={() => setRenaming(true)}>
                      <Pencil /> Rename…
                    </DropdownMenuItem>
                  )}
                  {canPublish && (
                    <DropdownMenuItem onSelect={() => setPublishing(true)}>
                      <Megaphone /> Publish to a status page…
                    </DropdownMenuItem>
                  )}
                  {can("attach") &&
                    (incident.parentId ? (
                      <DropdownMenuItem onSelect={() => detach.mutate(undefined)}>
                        <Link2Off /> Detach from{" "}
                        {incident.parentNumber ? `INC-${incident.parentNumber}` : "its incident"}
                      </DropdownMenuItem>
                    ) : (
                      <DropdownMenuItem onSelect={() => setAttaching(true)}>
                        <Link2 /> Attach to incident…
                      </DropdownMenuItem>
                    ))}
                </DropdownMenuContent>
              </DropdownMenu>
            )}
          </>
        }
      />
      <ResolveDialog
        incident={incident}
        open={resolving}
        onOpenChange={setResolving}
        onResolve={(resolution, note, report) => resolve.mutateAsync({ resolution, note, report })}
      />
      <RenameDialog
        key={incident.title}
        incident={incident}
        open={renaming}
        onOpenChange={setRenaming}
        onRename={(title) => rename.mutateAsync(title)}
      />
      <AttachDialog
        org={org}
        incident={incident}
        open={attaching}
        onOpenChange={setAttaching}
        onAttach={(parentId) => attach.mutateAsync(parentId)}
      />
      {canPublish && (
        <NewReportDialog
          org={org}
          pages={publishable}
          incident={{
            ...incident,
            checkIds: incident.attached.flatMap((child) => (child.checkId ? [child.checkId] : [])),
          }}
          open={publishing}
          onOpenChange={setPublishing}
          onCreated={() =>
            void queryClient.invalidateQueries({
              queryKey: incidentQuery(org, project, incidentId).queryKey,
            })
          }
        />
      )}

      {incident.checkId && <CoveringSloPills org={org} project={project} checkId={incident.checkId} className="mb-5" />}

      <DetailLayout>
        <DetailMain>
          <div className="mb-8">
            <StatStrip
              items={[
                {
                  label: open ? "Open for" : "Lasted",
                  value: <Elapsed from={incident.openedAt} to={incident.resolvedAt} />,
                },
                { label: "Acknowledged after", value: acknowledgedAfter },
                {
                  label: "Failing locations",
                  value: incident.checkId ? failing.length : "No check",
                  tone: failing.length > 0 ? "bad" : undefined,
                },
                { label: "Status reports", value: incident.reports.length },
              ]}
            />
          </div>
          {incident.cause && (
            <InlineAlert tone="info" title="Likely cause" className="mb-8">
              <Sparkles className="mr-1 inline size-3.5 align-[-2px]" aria-hidden />
              {incident.cause}
            </InlineAlert>
          )}
          <IncidentChangeEventsStrip org={org} project={project} openedAt={incident.openedAt} />
          <DetailTabs
            label="Incident"
            tabs={[
              {
                label: "Timeline",
                to: "/$org/$project/incidents/$incidentId",
                params: tabParams,
              },
              {
                label: "Status updates",
                to: "/$org/$project/incidents/$incidentId/status",
                params: tabParams,
                count: incident.reports.length || undefined,
              },
              {
                label: "Postmortem",
                to: "/$org/$project/incidents/$incidentId/postmortem",
                params: tabParams,
              },
            ]}
          >
            <Outlet />
          </DetailTabs>
        </DetailMain>

        <DetailRail>
          {rail.map((entry) =>
            "section" in entry ? (
              <Fragment key={entry.id}>{entry.section}</Fragment>
            ) : (
              <Section key={entry.id} id={entry.id} title={entry.title}>
                {entry.content}
              </Section>
            ),
          )}
        </DetailRail>
      </DetailLayout>
    </Page>
  );
}
