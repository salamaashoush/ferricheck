import { Link, createFileRoute, useNavigate } from "@tanstack/react-router";
import { useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import type { ReactNode } from "react";
import { ExternalLink, MoreHorizontal, Pencil, Send, Trash2 } from "lucide-react";
import { api, unwrap } from "#/api/client";
import { keys, statusPageQuery, statusReportQuery } from "#/api/queries";
import { ConfirmDialog, DialogField, FormDialog } from "#/components/app/dialog";
import { EmptyState } from "#/components/app/empty-state";
import { InlineAlert } from "#/components/app/inline-alert";
import { KeyValue } from "#/components/app/key-value";
import { DetailLayout, DetailMain, DetailRail, Page, PageHeader, Panel, Section } from "#/components/app/page";
import { PageSkeleton } from "#/components/app/skeletons";
import { StatusBadge, StatusDot, statusLabel } from "#/components/app/status";
import { UpdateReportDialog, UpdateStream } from "#/components/app/status-reports";
import { Timestamp } from "#/components/app/time";
import { useAction } from "#/hooks/use-action";
import { useRights } from "#/hooks/use-rights";
import { Button } from "#/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "#/components/ui/dropdown-menu";
import { Field, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";

export const Route = createFileRoute("/_app/$org/status-pages/$pageId/reports/$reportId")({
  loader: async ({ context, params }) => {
    const report = await context.queryClient.ensureQueryData(
      statusReportQuery(params.org, params.pageId, params.reportId),
    );
    return { crumb: report.title };
  },
  pendingComponent: () => <PageSkeleton template="detail" />,
  component: ReportPage,
});

function ReportPage() {
  const { org, pageId, reportId } = Route.useParams();
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const { data: page } = useSuspenseQuery(statusPageQuery(org, pageId));
  const { data: report } = useSuspenseQuery(statusReportQuery(org, pageId, reportId));
  const post = useRights(org).org("status_reports.post");
  const [updating, setUpdating] = useState(false);
  const [renaming, setRenaming] = useState(false);
  const [deleting, setDeleting] = useState(false);
  const [title, setTitle] = useState(report.title);
  const params = { path: { org, id: pageId, report: reportId } };
  const invalidates = [[...keys.org(org), "status-pages"], keys.incidents(org)];
  const publish = useAction(
    () =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/status-pages/{id}/reports/{report}/publish", {
          params,
          body: { notify: true },
        }),
      ),
    { success: "Published", invalidates },
  );
  const rename = useAction(
    (next: string) =>
      unwrap(api.PATCH("/api/v1/orgs/{org}/status-pages/{id}/reports/{report}", { params, body: { title: next } })),
    { success: "Report renamed", invalidates, inline: true },
  );
  const remove = useAction(
    () => unwrap(api.DELETE("/api/v1/orgs/{org}/status-pages/{id}/reports/{report}", { params })),
    {
      success: `${report.title} deleted`,
      inline: true,
      onSuccess: async () => {
        await navigate({ to: "/$org/status-pages/$pageId", params: { org, pageId } });
        queryClient.removeQueries({ queryKey: statusReportQuery(org, pageId, reportId).queryKey });
        await queryClient.invalidateQueries({ queryKey: [...keys.org(org), "status-pages"] });
      },
    },
  );
  const closed = report.state === "resolved" || report.state === "completed";
  const publicLink = `/status/${page.slug}/incidents/${report.id}${page.published ? "" : "?preview=true"}`;

  const rail: { id: string; title: string; content: ReactNode }[] = [
    {
      id: "components",
      title: closed ? "Components" : "Affected now",
      content: (
        <Panel className="p-4">
          {report.components.length === 0 ? (
            <p className="text-muted-foreground">
              {closed ? "Every component is free of it." : "It names no component."}
            </p>
          ) : (
            <ul className="flex flex-col gap-2">
              {report.components.map((component) => (
                <li key={component.componentId} className="flex items-center gap-2">
                  <StatusDot status={component.impact} />
                  <span className="min-w-0 flex-1 truncate">{component.name}</span>
                  <span className="text-muted-foreground">{statusLabel(component.impact)}</span>
                </li>
              ))}
            </ul>
          )}
        </Panel>
      ),
    },
    {
      id: "incidents",
      title: "Incidents",
      content: (
        <Panel className="p-4">
          {report.incidents.length === 0 && report.hiddenIncidents === 0 ? (
            <p className="text-muted-foreground">No incident is linked.</p>
          ) : (
            <ul className="flex flex-col gap-2">
              {report.incidents.map((incident) => (
                <li key={incident.id} className="flex min-w-0 items-center gap-2">
                  <StatusDot status={incident.status} />
                  <Link
                    to="/$org/$project/incidents/$incidentId"
                    params={{ org, project: incident.projectSlug, incidentId: incident.id }}
                    className="min-w-0 truncate text-link hover:underline"
                  >
                    INC-{incident.number} {incident.title}
                  </Link>
                </li>
              ))}
              {report.hiddenIncidents > 0 && (
                <li className="text-faint">+{report.hiddenIncidents} in projects you do not reach</li>
              )}
            </ul>
          )}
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
              {
                label: "Page",
                value: (
                  <Link to="/$org/status-pages/$pageId" params={{ org, pageId }} className="text-link hover:underline">
                    {page.title}
                  </Link>
                ),
              },
              ...(report.publishedAt
                ? [{ label: "Published", value: <Timestamp iso={report.publishedAt} absolute /> }]
                : []),
              ...(report.resolvedAt
                ? [{ label: "Resolved", value: <Timestamp iso={report.resolvedAt} absolute /> }]
                : []),
              {
                label: "Written by",
                value: report.automatic ? "Automation, untouched since" : "People",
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
        lead={<StatusDot status={report.draft ? "draft" : report.state} className="size-2.5" />}
        title={report.title}
        meta={[
          report.draft ? (
            <StatusBadge key="state" status="draft" label="Draft, not published" tone="warn" />
          ) : (
            <StatusBadge key="state" status={report.state} />
          ),
          <span key="kind">{report.kind === "maintenance" ? "Maintenance" : "Incident"}</span>,
          <span key="updates">
            {report.updates} {report.updates === 1 ? "update" : "updates"}
          </span>,
        ]}
        actions={
          <>
            {!report.draft && (
              <Button variant="outline" asChild>
                <a href={publicLink} target="_blank" rel="noreferrer">
                  <ExternalLink /> View on page
                </a>
              </Button>
            )}
            {post && report.draft && (
              <Button onClick={() => publish.mutate(undefined)} disabled={publish.isPending}>
                <Send /> Publish
              </Button>
            )}
            {post && !closed && (
              <Button variant={report.draft ? "outline" : "default"} onClick={() => setUpdating(true)}>
                Post update
              </Button>
            )}
            {post && (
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
                  <DropdownMenuItem variant="destructive" onSelect={() => setDeleting(true)}>
                    <Trash2 /> Delete report…
                  </DropdownMenuItem>
                </DropdownMenuContent>
              </DropdownMenu>
            )}
          </>
        }
      />
      {report.draft && (
        <InlineAlert tone="warn" title="Nobody outside the organization sees this yet" className="mt-6">
          Automation drafted it when a check failed. Publish it as it is, or post an update first to change what it
          says.
        </InlineAlert>
      )}
      <DetailLayout>
        <DetailMain>
          <Section id="updates" title="Updates">
            {report.updatesList.length === 0 ? (
              <EmptyState variant="inline" title="No updates yet." />
            ) : (
              <UpdateStream updates={report.updatesList} />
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
      {post && (
        <>
          <UpdateReportDialog
            key={report.updatedAt}
            org={org}
            report={report}
            open={updating}
            onOpenChange={setUpdating}
          />
          <FormDialog
            open={renaming}
            onOpenChange={(next) => {
              setRenaming(next);
              if (!next) setTitle(report.title);
            }}
            size="sm"
            title="Rename the report"
            submitLabel="Rename"
            errorTitle="Not renamed"
            submitDisabled={!title.trim() || title.trim() === report.title}
            onSubmit={() => rename.mutateAsync(title.trim())}
          >
            <Field>
              <FieldLabel htmlFor="report-rename">Title</FieldLabel>
              <DialogField name="title">
                {(error) => (
                  <Input
                    id="report-rename"
                    value={title}
                    onChange={(event) => setTitle(event.target.value)}
                    aria-invalid={Boolean(error) || undefined}
                  />
                )}
              </DialogField>
            </Field>
          </FormDialog>
          <ConfirmDialog
            open={deleting}
            onOpenChange={setDeleting}
            title={`Delete ${report.title}?`}
            description="It leaves the page and its history, and the uptime it cost comes back. Subscribers who were told are not told again. This cannot be undone."
            action="Delete report"
            onConfirm={() => remove.mutateAsync(undefined)}
          />
        </>
      )}
    </Page>
  );
}
