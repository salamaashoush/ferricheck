import { Link, createFileRoute, useNavigate } from "@tanstack/react-router";
import { useQuery, useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { Cable, Plus } from "lucide-react";
import { z } from "zod";
import { api, unwrap } from "#/api/client";
import { keys, orgQuery, projectsQuery, tunnelsQuery } from "#/api/queries";
import type { Tunnel } from "#/api/queries";
import { DataTable, aboveRowLink, rowLink } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { FormDialog, KEEP_OPEN } from "#/components/app/dialog";
import { retireServerError, useAppForm } from "#/components/app/form";
import { PageHeader } from "#/components/app/page";
import { SettingsCard } from "#/components/app/settings";
import { PageSkeleton } from "#/components/app/skeletons";
import { Timestamp } from "#/components/app/time";
import { SegmentedControl } from "#/components/app/toolbar";
import { TokenReveal, TunnelStatus, allowlistOf } from "#/components/app/tunnels";
import { useCreateDialog } from "#/hooks/use-create-dialog";
import { Button } from "#/components/ui/button";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";

export const Route = createFileRoute("/_app/$org/settings/tunnels/")({
  validateSearch: z.object({
    project: z.string().optional(),
    ended: z.boolean().optional(),
    create: z.boolean().optional(),
  }),
  loaderDeps: ({ search }) => ({ project: search.project, ended: search.ended ?? false }),
  loader: async ({ context, params, deps }) => {
    const [projects] = await Promise.all([
      context.queryClient.ensureQueryData(projectsQuery(params.org)),
      context.queryClient.ensureQueryData(orgQuery(params.org)),
    ]);
    const project = projects.find((p) => p.id === deps.project) ?? projects[0];
    if (project) await context.queryClient.ensureQueryData(tunnelsQuery(params.org, project.id, deps.ended));
  },
  head: () => ({ meta: [{ title: "Tunnels · ferricheck" }] }),
  pendingComponent: () => <PageSkeleton template="settings" />,
  component: Tunnels,
});

function allowed(tunnel: Tunnel) {
  if (tunnel.allowlist.length === 0) return <span className="text-faint">Nothing yet</span>;
  const text = tunnel.allowlist.join(", ");
  return (
    <span className="truncate font-mono type-meta text-muted-foreground" title={text}>
      {text}
    </span>
  );
}

function columns(org: string, ephemeral: boolean): Column<Tunnel>[] {
  return [
    {
      id: "name",
      header: "Tunnel",
      grow: true,
      cell: (tunnel) => (
        <Link
          to="/$org/settings/tunnels/$tunnelId"
          params={{ org, tunnelId: tunnel.id }}
          className={`truncate font-mono ${rowLink}`}
        >
          {tunnel.name}
        </Link>
      ),
    },
    { id: "status", header: "Status", width: "w-28", cell: (tunnel) => <TunnelStatus tunnel={tunnel} /> },
    { id: "allowlist", header: "Reaches", hideBelow: "sm", cell: allowed },
    ephemeral
      ? {
          id: "opened",
          header: "Opened",
          align: "end",
          hideBelow: "md",
          cell: (tunnel) => <Timestamp iso={tunnel.createdAt} className={`text-muted-foreground ${aboveRowLink}`} />,
        }
      : { id: "checks", header: "Checks", align: "end", hideBelow: "md", cell: (tunnel) => tunnel.checks },
  ];
}

type NewTunnel = { name: string; allowlist: string };

function NewTunnelDialog({
  org,
  projectId,
  open,
  onOpenChange,
}: {
  org: string;
  projectId: string;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const queryClient = useQueryClient();
  const [created, setCreated] = useState<{ name: string; token: string }>();
  const form = useAppForm({
    defaultValues: { name: "", allowlist: "" } as NewTunnel,
    listeners: { onChange: retireServerError },
    validators: {
      onSubmit: ({ value }) =>
        value.name.trim() ? undefined : { fields: { name: "Name the tunnel after the network it reaches." } },
    },
    onSubmit: async ({ value }) => {
      const made = await unwrap(
        api.POST("/api/v1/orgs/{org}/tunnels", {
          params: { path: { org } },
          body: { projectId, name: value.name.trim(), allowlist: allowlistOf(value.allowlist) },
        }),
      );
      await queryClient.invalidateQueries({ queryKey: keys.tunnels(org) });
      setCreated({ name: made.tunnel.name, token: made.token });
    },
  });
  return (
    <FormDialog
      open={open}
      onOpenChange={(next) => {
        onOpenChange(next);
        if (!next) setCreated(undefined);
      }}
      size={created ? "lg" : "md"}
      title={created ? `Start an agent for ${created.name}` : "New tunnel"}
      description={
        created
          ? "Copy the token now; it is not shown again."
          : "Its token is shown once, with the command that starts an agent."
      }
      submitLabel="Create tunnel"
      errorTitle="Tunnel not created"
      form={form}
      onSubmit={() => KEEP_OPEN}
      result={created && <TokenReveal title={`Token for ${created.name}`} name={created.name} token={created.token} />}
    >
      <form.AppField name="name">
        {(field) => (
          <field.TextField
            label="Name"
            placeholder="office"
            autoComplete="off"
            className="font-mono sm:w-64"
            description={
              <>
                What the agent&apos;s <code>--name</code> says: lowercase letters, digits, dots, dashes and underscores.
              </>
            }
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
    </FormDialog>
  );
}

function Tunnels() {
  const { org } = Route.useParams();
  const search = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const { data: organization } = useSuspenseQuery(orgQuery(org));
  const project = projects.find((p) => p.id === search.project) ?? projects[0];
  const projectId = project?.id ?? "";
  const ended = search.ended ?? false;
  const tunnels = useQuery({ ...tunnelsQuery(org, projectId, ended), enabled: Boolean(projectId) });
  const admin = !organization.restricted && (organization.role === "owner" || organization.role === "admin");
  const [creating, setCreating] = useCreateDialog();
  const own = tunnels.data?.filter((tunnel) => !tunnel.ephemeral);
  const runs = tunnels.data?.filter((tunnel) => tunnel.ephemeral);
  return (
    <>
      <PageHeader
        title="Tunnels"
        description="Reach hosts only your network can: an agent you run inside it connects out to ferricheck, and checks, suites and sessions that name the tunnel connect through it to what its allowlist names."
        actions={
          projects.length > 1 && (
            <Select
              value={projectId}
              onValueChange={(id) => void navigate({ search: (prev) => ({ ...prev, project: id }), replace: true })}
            >
              <SelectTrigger aria-label="Project" className="w-48">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {projects.map((p) => (
                  <SelectItem key={p.id} value={p.id}>
                    {p.name}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          )
        }
      />

      <SettingsCard
        id="tunnels"
        title="Tunnels"
        description={`The tunnels checks and sessions in ${project?.name ?? "the project"} can go through.`}
        hint={admin ? undefined : "Only owners and admins can create and change tunnels."}
        headerActions={
          admin && (
            <Button size="sm" onClick={() => setCreating(true)}>
              <Plus /> New tunnel
            </Button>
          )
        }
        list={
          <DataTable
            bare
            label="Tunnels"
            rows={own}
            loading={tunnels.isPending}
            error={tunnels.error}
            onRetry={() => void tunnels.refetch()}
            rowKey={(tunnel) => tunnel.id}
            columns={columns(org, false)}
            empty={
              <EmptyState
                icon={Cable}
                title="No tunnels yet"
                description="Create one, then start its agent on a machine inside the network."
              />
            }
          />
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
            onChange={(value) => navigate({ search: (prev) => ({ ...prev, ended: value === "all" }), replace: true })}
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

      {admin && <NewTunnelDialog org={org} projectId={projectId} open={creating} onOpenChange={setCreating} />}
    </>
  );
}
