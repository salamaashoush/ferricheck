import { Link, createFileRoute } from "@tanstack/react-router";
import { useQuery } from "@tanstack/react-query";
import { Link2 } from "lucide-react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { keys, shareLinksQuery } from "#/api/queries";
import { DataTable, Truncate } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { ConfirmDialog } from "#/components/app/dialog";
import { EmptyState } from "#/components/app/empty-state";
import { PageHeader } from "#/components/app/page";
import { SettingsCard } from "#/components/app/settings";
import { PageSkeleton } from "#/components/app/skeletons";
import { StatusBadge } from "#/components/app/status";
import { Timestamp } from "#/components/app/time";
import { Button } from "#/components/ui/button";
import { useAction } from "#/hooks/use-action";
import { useRights } from "#/hooks/use-rights";

export const Route = createFileRoute("/_app/$org/$project/settings/share-links")({
  staticData: { crumb: "Share links" },
  loader: ({ context, params }) => context.queryClient.ensureQueryData(shareLinksQuery(params.org, params.project)),
  pendingComponent: () => <PageSkeleton template="settings" />,
  component: ShareLinks,
});

type ShareLink = Schemas["ShareLink"];

const KIND: Record<ShareLink["kind"], string> = {
  run: "Run",
  suite_run: "Suite run",
  incident: "Incident",
  session: "Session",
};

function ObjectLink({ org, project, link }: { org: string; project: string; link: ShareLink }) {
  const title = link.title ?? "Deleted since";
  const className = "truncate text-link hover:underline";
  switch (link.kind) {
    case "run":
      return (
        <Link to="/$org/$project/runs/$runId" params={{ org, project, runId: link.objectId }} className={className}>
          {title}
        </Link>
      );
    case "incident":
      return (
        <Link
          to="/$org/$project/incidents/$incidentId"
          params={{ org, project, incidentId: link.objectId }}
          className={className}
        >
          {title}
        </Link>
      );
    case "session":
      return (
        <Link
          to="/$org/$project/sessions/$sessionId"
          params={{ org, project, sessionId: link.objectId }}
          className={className}
        >
          {title}
        </Link>
      );
    case "suite_run":
      return <Truncate>{title}</Truncate>;
  }
}

function ShareLinks() {
  const { org, project } = Route.useParams();
  const rights = useRights(org);
  const manage = rights.project(project, "share_links.manage");
  const links = useQuery(shareLinksQuery(org, project));
  const revoke = useAction(
    (link: ShareLink) =>
      unwrap(
        api.DELETE("/api/v1/orgs/{org}/projects/{project}/share-links/{id}", {
          params: { path: { org, project, id: link.id } },
        }),
      ),
    {
      success: "Link revoked; it no longer opens",
      invalidates: [[...keys.org(org), "projects", project, "share-links"]],
      inline: true,
    },
  );
  const columns: Column<ShareLink>[] = [
    {
      id: "what",
      header: "Shares",
      grow: true,
      cell: (link) => (
        <span className="flex min-w-0 items-baseline gap-2">
          <span className="shrink-0 text-muted-foreground">{KIND[link.kind]}</span>
          <ObjectLink org={org} project={project} link={link} />
        </span>
      ),
    },
    { id: "status", header: "Status", width: "w-28", cell: (link) => <StatusBadge status={link.status} /> },
    {
      id: "by",
      header: "Made by",
      width: "w-40",
      hideBelow: "md",
      cell: (link) => (
        <Truncate className="text-muted-foreground">{link.createdBy ?? "Someone since removed"}</Truncate>
      ),
    },
    {
      id: "opened",
      header: "Last opened",
      width: "w-32",
      hideBelow: "sm",
      cell: (link) =>
        link.lastOpenedAt ? (
          <Timestamp iso={link.lastOpenedAt} className="text-muted-foreground" />
        ) : (
          <span className="text-faint">Never</span>
        ),
    },
    {
      id: "expires",
      header: "Expires",
      width: "w-32",
      align: "end",
      hideBelow: "lg",
      cell: (link) => <Timestamp iso={link.expiresAt} className="text-muted-foreground" />,
    },
    ...(manage
      ? [
          {
            id: "actions",
            header: <span className="sr-only">Actions</span>,
            width: "w-24",
            cell: (link: ShareLink) =>
              link.status === "active" && (
                <div className="flex justify-end">
                  <ConfirmDialog
                    title="Revoke this link?"
                    description="It stops opening at once, for everyone it was sent to. Make a new one to share again."
                    action="Revoke link"
                    onConfirm={() => revoke.mutateAsync(link)}
                  >
                    <Button variant="ghost" size="sm">
                      Revoke
                    </Button>
                  </ConfirmDialog>
                </div>
              ),
          },
        ]
      : []),
  ];
  return (
    <>
      <PageHeader
        title="Share links"
        description="Links that open a run, a suite run, an incident or a session's recording for someone outside the organization, read only, until they expire or are revoked."
      />
      <SettingsCard
        title="Links"
        description="Share from a run's, suite run's, incident's or ended session's page. Each link is shown once when it is made."
        list={
          <DataTable
            bare
            label="Share links"
            rows={links.data}
            loading={links.isPending}
            error={links.error}
            onRetry={() => void links.refetch()}
            rowKey={(link) => link.id}
            columns={columns}
            empty={
              <EmptyState
                icon={Link2}
                title="Nothing shared yet"
                description="A link made from a page lists here with who made it and when it was last opened."
              />
            }
          />
        }
      />
    </>
  );
}
