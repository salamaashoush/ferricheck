import { Link, createFileRoute, useNavigate } from "@tanstack/react-router";
import { useQuery, useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { Cable, Plus } from "lucide-react";
import { z } from "zod";
import { cn } from "cn";
import { api, unwrap } from "#/api/client";
import { keys, projectsQuery, tunnelsQuery } from "#/api/queries";
import type { Tunnel } from "#/api/queries";
import { DataTable, aboveRowLink, rowLink } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { FilterBar } from "#/components/app/filter-bar";
import { FormDialog } from "#/components/app/dialog";
import { retireServerError, useAppForm } from "#/components/app/form";
import { InlineAlert } from "#/components/app/inline-alert";
import { plural } from "#/components/app/locations";
import { PageHeader } from "#/components/app/page";
import { SettingsCard } from "#/components/app/settings";
import { PageSkeleton } from "#/components/app/skeletons";
import { Timestamp } from "#/components/app/time";
import { SearchField, SegmentedControl } from "#/components/app/toolbar";
import { READ_ONLY, TunnelStatus, allowlistOf, managesTunnels, rememberKey } from "#/components/app/tunnels";
import { useCreateDialog } from "#/hooks/use-create-dialog";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";

const STATUSES = ["online", "degraded", "offline", "never_connected"] as const;
type Status = (typeof STATUSES)[number];

const STATUS_LABEL: Record<Status, string> = {
  online: "Online",
  degraded: "Degraded",
  offline: "Offline",
  never_connected: "Never connected",
};

export const Route = createFileRoute("/_app/$org/$project/settings/tunnels/")({
  validateSearch: z.object({
    ended: z.boolean().optional(),
    create: z.boolean().optional(),
    q: z.string().optional(),
    status: z.enum(STATUSES).optional(),
  }),
  loaderDeps: ({ search }) => ({ ended: search.ended ?? false }),
  loader: ({ context, params, deps }) =>
    context.queryClient.ensureQueryData(tunnelsQuery(params.org, params.project, deps.ended)),
  head: () => ({ meta: [{ title: "Tunnels · ferricheck" }] }),
  pendingComponent: () => <PageSkeleton template="settings" />,
  component: Tunnels,
});

/** Past this many tunnels the list gets a search and a status filter. */
const FILTER_FROM = 8;

function allowed(tunnel: Tunnel) {
  if (tunnel.allowlist.length === 0) return <span className="text-faint">Nothing yet</span>;
  const text = tunnel.allowlist.join(", ");
  return (
    <span className="truncate font-mono type-meta text-muted-foreground" title={text}>
      {text}
    </span>
  );
}

function agents(tunnel: Tunnel) {
  if (tunnel.agentsOnline === 0)
    return <span className="text-faint">{tunnel.status === "never_connected" ? "None yet" : "None"}</span>;
  return (
    <span className="tabular-nums" title={`${tunnel.sockets} of ${plural(tunnel.socketsWanted, "socket")}`}>
      {tunnel.agentsOnline}
    </span>
  );
}

function columns(org: string, ephemeral: boolean): Column<Tunnel>[] {
  return [
    { id: "status", header: "Status", width: "w-40", cell: (tunnel) => <TunnelStatus tunnel={tunnel} /> },
    {
      id: "name",
      header: "Tunnel",
      grow: true,
      cell: (tunnel) => (
        <span className="flex min-w-0 items-center gap-2">
          <Link
            to="/$org/$project/settings/tunnels/$tunnelId"
            params={{ org, project: tunnel.projectSlug, tunnelId: tunnel.id }}
            className={cn("truncate font-mono", rowLink)}
          >
            {tunnel.name}
          </Link>
          {tunnel.outdatedAgents > 0 && (
            <Badge variant="outline" className="shrink-0">
              Outdated
            </Badge>
          )}
        </span>
      ),
    },
    { id: "agents", header: "Agents", align: "end", hideBelow: "sm", cell: agents },
    { id: "allowlist", header: "Reaches", hideBelow: "md", cell: allowed },
    ephemeral
      ? {
          id: "run",
          header: "For",
          hideBelow: "lg",
          cell: (tunnel) =>
            tunnel.suiteRun ? (
              <Link
                to="/$org/$project/suites/$runId"
                params={{ org, project: tunnel.projectSlug, runId: tunnel.suiteRun.id }}
                className={cn("truncate text-link hover:underline", aboveRowLink)}
              >
                Suite run{" "}
                {[tunnel.suiteRun.branch, tunnel.suiteRun.commit?.slice(0, 7)].filter(Boolean).join(" ") || "of CI"}
              </Link>
            ) : (
              <span className="text-faint">Not used yet</span>
            ),
        }
      : { id: "checks", header: "Checks", align: "end", hideBelow: "sm", cell: (tunnel) => tunnel.checks },
    ...(ephemeral
      ? [
          {
            id: "opened",
            header: "Opened",
            align: "end" as const,
            hideBelow: "md" as const,
            cell: (tunnel: Tunnel) => (
              <Timestamp iso={tunnel.createdAt} className={`text-muted-foreground ${aboveRowLink}`} />
            ),
          },
        ]
      : []),
  ];
}

type NewTunnel = { name: string; allowlist: string; description: string };

function NewTunnelDialog({
  org,
  project,
  open,
  onOpenChange,
}: {
  org: string;
  project: string;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const queryClient = useQueryClient();
  const navigate = useNavigate();
  const form = useAppForm({
    defaultValues: { name: "", allowlist: "", description: "" } as NewTunnel,
    listeners: { onChange: retireServerError },
    validators: {
      onSubmit: ({ value }) =>
        value.name.trim() ? undefined : { fields: { name: "Name the tunnel after the network it reaches." } },
    },
    onSubmit: async ({ value }) => {
      const made = await unwrap(
        api.POST("/api/v1/orgs/{org}/projects/{project}/tunnels", {
          params: { path: { org, project } },
          body: {
            name: value.name.trim(),
            allowlist: allowlistOf(value.allowlist),
            description: value.description.trim(),
          },
        }),
      );
      await queryClient.invalidateQueries({ queryKey: keys.tunnels(org) });
      rememberKey(made.tunnel.id, { id: made.key.key.id, name: made.key.key.name, token: made.key.token });
      void navigate({
        to: "/$org/$project/settings/tunnels/$tunnelId/agents/new",
        params: { org, project, tunnelId: made.tunnel.id },
      });
    },
  });
  return (
    <FormDialog
      open={open}
      onOpenChange={onOpenChange}
      title="New tunnel"
      description="Then start its agent inside the network: the next page has its first key and the commands."
      submitLabel="Create tunnel"
      errorTitle="Tunnel not created"
      form={form}
    >
      <form.AppField name="name">
        {(field) => (
          <field.TextField
            label="Name"
            placeholder="office"
            autoComplete="off"
            className="font-mono sm:w-64"
            description="After the network it reaches: lowercase letters, digits, dots, dashes and underscores."
          />
        )}
      </form.AppField>
      <form.AppField name="allowlist">
        {(field) => (
          <field.TextareaField
            label="Allowlist"
            rows={4}
            className="font-mono type-meta"
            placeholder={"localhost:3000\n*.corp.example.com:443,8000-8100\n10.0.0.0/8:*"}
            description="The hosts and ports jobs may reach through it, one per line. An empty allowlist reaches nothing."
          />
        )}
      </form.AppField>
      <form.AppField name="description">
        {(field) => (
          <field.TextField
            label="Description"
            placeholder="The office network"
            autoComplete="off"
            description="Optional. Shown under its name."
          />
        )}
      </form.AppField>
    </FormDialog>
  );
}

/** The one condition worth a line above the list: tunnels whose checks have no agent. */
function Attention({ org, tunnels }: { org: string; tunnels: Tunnel[] }) {
  const down = tunnels.filter(
    (t) => t.attention && (t.status === "offline" || (t.status === "never_connected" && t.offlineAlertedAt)),
  );
  if (down.length === 0) return null;
  if (down.length > 1) {
    return (
      <InlineAlert tone="bad" title={`${down.length} tunnels have no agent`} className="mb-6">
        {down.map((t) => t.name).join(", ")}. Checks through them are not judged.
      </InlineAlert>
    );
  }
  const [tunnel] = down as [Tunnel];
  return (
    <InlineAlert
      tone="bad"
      className="mb-6"
      title={`${tunnel.name} has no agent`}
      action={
        <Button asChild variant="outline" size="sm">
          <Link
            to="/$org/$project/settings/tunnels/$tunnelId"
            params={{ org, project: tunnel.projectSlug, tunnelId: tunnel.id }}
          >
            View tunnel
          </Link>
        </Button>
      }
    >
      {`${plural(tunnel.checks, "check")} through it ${tunnel.checks === 1 ? "is" : "are"} not judged until an agent is back.`}
    </InlineAlert>
  );
}

function Tunnels() {
  const { org, project: slug } = Route.useParams();
  const search = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const project = projects.find((p) => p.slug === slug);
  const ended = search.ended ?? false;
  const tunnels = useQuery(tunnelsQuery(org, slug, ended));
  const admin = managesTunnels(project);
  const [creating, setCreating] = useCreateDialog();
  const own = (tunnels.data ?? []).filter((tunnel) => !tunnel.ephemeral);
  const runs = tunnels.data?.filter((tunnel) => tunnel.ephemeral);
  const filtering = own.length > FILTER_FROM;
  const query = (search.q ?? "").trim().toLowerCase();
  const shown = tunnels.data
    ? own.filter(
        (t) =>
          (!search.status || t.status === search.status) &&
          (!query || t.name.includes(query) || t.allowlist.some((entry) => entry.includes(query))),
      )
    : undefined;
  const online = own.reduce((sum, t) => sum + t.agentsOnline, 0);
  const setSearch = (next: { q?: string; status?: Status; ended?: boolean }) =>
    void navigate({ search: (prev) => ({ ...prev, ...next }), replace: true });
  const newTunnel = admin && (
    <Button size="sm" onClick={() => setCreating(true)}>
      <Plus /> New tunnel
    </Button>
  );
  return (
    <>
      <PageHeader
        title="Tunnels"
        description="Reach hosts only your network can: an agent you run inside it connects out to ferricheck, and checks, suites and sessions that name the tunnel go through it to what its allowlist names."
      />
      <Attention org={org} tunnels={own} />

      <SettingsCard
        id="tunnels"
        title="Tunnels"
        description={`The tunnels ${project?.name ?? "the project"}'s checks, suites and sessions can go through.`}
        hint={
          own.length > 0
            ? `${plural(own.length, "tunnel")}, ${plural(online, "agent")} online.${admin ? "" : ` ${READ_ONLY}`}`
            : admin
              ? undefined
              : READ_ONLY
        }
        headerActions={own.length > 0 && newTunnel}
        list={
          <>
            {filtering && (
              <div className="border-b px-6 pt-3 pb-0">
                <FilterBar
                  active={(search.q ? 1 : 0) + (search.status ? 1 : 0)}
                  onClear={() => setSearch({ q: undefined, status: undefined })}
                >
                  <SearchField
                    value={search.q ?? ""}
                    onChange={(q) => setSearch({ q: q || undefined })}
                    placeholder="Search tunnels"
                    label="Search tunnels"
                  />
                  <SegmentedControl
                    label="Status"
                    value={search.status ?? "all"}
                    onChange={(value) => setSearch({ status: value === "all" ? undefined : value })}
                    items={[
                      { value: "all" as const, label: "All", count: own.length },
                      ...STATUSES.map((status) => ({
                        value: status,
                        label: STATUS_LABEL[status],
                        count: own.filter((t) => t.status === status).length,
                      })),
                    ]}
                  />
                </FilterBar>
              </div>
            )}
            <DataTable
              bare
              label="Tunnels"
              rows={shown}
              loading={tunnels.isPending}
              error={tunnels.error}
              onRetry={() => void tunnels.refetch()}
              rowKey={(tunnel) => tunnel.id}
              columns={columns(org, false)}
              empty={
                own.length > 0 ? (
                  <EmptyState
                    variant="inline"
                    title={`No tunnels match${search.q ? ` “${search.q}”` : " this filter"}.`}
                    action={
                      <Button variant="ghost" size="sm" onClick={() => setSearch({ q: undefined, status: undefined })}>
                        Clear filters
                      </Button>
                    }
                  />
                ) : (
                  <EmptyState
                    icon={Cable}
                    title="No tunnels yet"
                    description={
                      <>
                        Reach hosts only your network can, without running a runner there. Want the whole check to run
                        inside?{" "}
                        <Link to="/$org/settings/locations" params={{ org }} className="text-link hover:underline">
                          Add a private location.
                        </Link>
                      </>
                    }
                    action={newTunnel}
                  />
                )
              }
            />
          </>
        }
      />

      <SettingsCard
        id="runs"
        title="Run tunnels"
        description={
          <>
            Opened by <code className="font-mono type-meta">ferricheck run --tunnel</code> for one CI run, to what its
            tests reach, and closed when the run ends.
          </>
        }
        headerActions={
          <SegmentedControl
            label="Run tunnels"
            size="sm"
            value={ended ? "all" : "open"}
            onChange={(value) => setSearch({ ended: value === "all" || undefined })}
            items={[
              { value: "open", label: "Open" },
              { value: "all", label: "With ended" },
            ]}
          />
        }
        list={
          <DataTable
            bare
            label="Run tunnels"
            rows={runs}
            loading={tunnels.isPending}
            error={tunnels.error}
            onRetry={() => void tunnels.refetch()}
            rowKey={(tunnel) => tunnel.id}
            columns={columns(org, true)}
            empty={
              <EmptyState
                variant="inline"
                title={ended ? "No run tunnels yet." : "No run has a tunnel open."}
                description={ended ? "Ended ones are listed once a run used one." : undefined}
              />
            }
          />
        }
      />

      {admin && <NewTunnelDialog org={org} project={slug} open={creating} onOpenChange={setCreating} />}
    </>
  );
}
