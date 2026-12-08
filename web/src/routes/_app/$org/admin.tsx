import { createFileRoute, notFound } from "@tanstack/react-router";
import { useQuery } from "@tanstack/react-query";
import { Activity, Building2, Database, RefreshCw, Server, ShieldCheck } from "lucide-react";
import { useState } from "react";
import { ApiError, api, errorMessage, loadEvery, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { DataTable, Truncate } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { InlineAlert } from "#/components/app/inline-alert";
import { KeyValue } from "#/components/app/key-value";
import { Page, PageHeader, Panel } from "#/components/app/page";
import { PageSkeleton } from "#/components/app/skeletons";
import { StatStrip } from "#/components/app/stat";
import { StatusBadge, statusLabel } from "#/components/app/status";
import { Timestamp } from "#/components/app/time";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Skeleton } from "#/components/ui/skeleton";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "#/components/ui/tabs";
import { useAction } from "#/hooks/use-action";
import { count } from "#/lib/format";
import { useServerMeta } from "#/lib/meta";

export const Route = createFileRoute("/_app/$org/admin")({
  beforeLoad: ({ context }) => {
    if (!context.me.user.isStaff) throw notFound();
  },
  staticData: { crumb: "Admin" },
  pendingComponent: () => <PageSkeleton template="list" />,
  component: Admin,
});

const ORGS_KEY = ["admin", "organizations"] as const;
const DIAGNOSTICS_KEY = ["admin", "diagnostics"] as const;
const PLANS: Schemas["Plan"][] = ["free", "pro", "team", "enterprise"];

type InstanceDiagnostics = {
  version: string;
  buildSha: string | null;
  dbLatencyMs: number;
  migrationsApplied: number;
  latestMigrationVersion: number | null;
  storageKind: string;
  emailEnabled: boolean;
  aiConfigured: boolean;
  signupMode: string;
  allowPrivateEgress: boolean;
  egressHasCustomPolicy: boolean;
  runnersTotal: number;
  runnersOnline: number;
  queuedJobs: number;
  runningJobs: number;
  orgsCount: number;
  projectsCount: number;
  checksCount: number;
  slosCount: number;
  openIncidentsCount: number;
};

async function fetchDiagnostics(): Promise<InstanceDiagnostics> {
  const response = await fetch("/api/v1/admin/diagnostics", {
    credentials: "same-origin",
    headers: { accept: "application/json" },
  });
  if (!response.ok) {
    let body: { error?: { code?: string; message?: string; field?: string } } | undefined;
    try {
      body = (await response.json()) as typeof body;
    } catch {
      body = undefined;
    }
    throw new ApiError(
      response.status,
      body?.error?.code ?? "error",
      body?.error?.message ?? response.statusText,
      body?.error?.field,
    );
  }
  return (await response.json()) as InstanceDiagnostics;
}

function storageKindLabel(kind: string): string {
  switch (kind) {
    case "s3":
      return "S3";
    case "file":
      return "Local file";
    case "memory":
      return "In-memory";
    default:
      return statusLabel(kind);
  }
}

function formatLatencyMs(value: number): string {
  if (value < 10) return `${value.toFixed(2)} ms`;
  if (value < 100) return `${value.toFixed(1)} ms`;
  return `${Math.round(value)} ms`;
}

function Admin() {
  const meta = useServerMeta();
  const [tab, setTab] = useState("diagnostics");

  const diagnostics = useQuery({
    queryKey: DIAGNOSTICS_KEY,
    queryFn: fetchDiagnostics,
  });

  const orgs = useQuery({
    queryKey: ORGS_KEY,
    queryFn: () =>
      loadEvery((before) => api.GET("/api/v1/admin/organizations", { params: { query: { before, limit: 200 } } })),
  });

  const setPlan = useAction(
    ({ id, plan }: { id: string; plan: Schemas["Plan"] }) =>
      unwrap(api.PUT("/api/v1/admin/organizations/{id}/plan", { params: { path: { id } }, body: { plan } })),
    {
      success: (_, { plan }) => (plan === "free" ? "Assignment removed" : `${statusLabel(plan)} assigned`),
      invalidates: [ORGS_KEY],
    },
  );

  const refreshing = diagnostics.isFetching || orgs.isFetching;
  const handleRefresh = () => {
    void diagnostics.refetch();
    void orgs.refetch();
  };

  return (
    <Page>
      <PageHeader
        title="Instance Admin"
        description={
          meta.plans
            ? "System diagnostics, fleet health, and organization management. Staff only."
            : "System diagnostics, fleet health, and every organization on this install. Staff only."
        }
        actions={
          <Button variant="outline" size="sm" onClick={handleRefresh} disabled={refreshing}>
            <RefreshCw className={refreshing ? "size-3.5 animate-spin" : "size-3.5"} aria-hidden />
            Refresh
          </Button>
        }
      />

      <Tabs value={tab} onValueChange={setTab} className="gap-4">
        <TabsList>
          <TabsTrigger value="diagnostics">
            <Activity className="size-3.5" aria-hidden />
            System &amp; Diagnostics
          </TabsTrigger>
          <TabsTrigger value="organizations">
            <Building2 className="size-3.5" aria-hidden />
            Organizations
            {orgs.data && (
              <span className="ml-0.5 rounded-full bg-background/80 px-1.5 type-meta text-muted-foreground tabular-nums">
                {count(orgs.data.length)}
              </span>
            )}
          </TabsTrigger>
        </TabsList>

        <TabsContent value="diagnostics" className="space-y-4">
          <DiagnosticsTab
            data={diagnostics.data}
            loading={diagnostics.isPending}
            error={diagnostics.error}
            onRetry={() => void diagnostics.refetch()}
          />
        </TabsContent>

        <TabsContent value="organizations" className="space-y-3">
          {meta.plans && (
            <p className="max-w-[72ch] type-prose text-muted-foreground">
              Choosing a plan assigns it whatever the organization&apos;s subscription says; Free removes the
              assignment, and the plan follows the subscription again.
            </p>
          )}
          <DataTable
            label="Organizations"
            rows={orgs.data}
            loading={orgs.isPending}
            error={orgs.error}
            onRetry={() => void orgs.refetch()}
            rowKey={(org) => org.id}
            hidden={meta.plans ? undefined : ["billing", "plan"]}
            empty={<EmptyState icon={Building2} title="No organizations" description="Nobody has signed up yet." />}
            columns={[
              {
                id: "org",
                header: "Organization",
                grow: true,
                cell: (org) => <Truncate className="font-medium">{org.name}</Truncate>,
              },
              {
                id: "slug",
                header: "Slug",
                width: "w-56",
                hideBelow: "lg",
                cell: (org) => <Truncate className="font-mono type-meta text-muted-foreground">{org.slug}</Truncate>,
              },
              {
                id: "billing",
                header: "Billing",
                width: "w-28",
                hideBelow: "md",
                cell: (org) =>
                  org.assigned ? (
                    <span className="text-muted-foreground">Assigned</span>
                  ) : (
                    org.billingStatus && <span className="text-muted-foreground">{statusLabel(org.billingStatus)}</span>
                  ),
              },
              {
                id: "plan",
                header: "Plan",
                cell: (org) => (
                  <Select
                    value={org.plan}
                    onValueChange={(chosen) => {
                      const plan = PLANS.find((known) => known === chosen);
                      if (plan) setPlan.mutate({ id: org.id, plan });
                    }}
                  >
                    <SelectTrigger size="sm" aria-label={`Plan of ${org.name}`} className="w-32">
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      {PLANS.map((plan) => (
                        <SelectItem key={plan} value={plan}>
                          {statusLabel(plan)}
                        </SelectItem>
                      ))}
                    </SelectContent>
                  </Select>
                ),
              },
              { id: "members", header: "Members", align: "end", hideBelow: "sm", cell: (org) => org.members },
              { id: "checks", header: "Checks", align: "end", cell: (org) => org.checks },
              { id: "runs", header: "Runs, 30 days", align: "end", hideBelow: "md", cell: (org) => count(org.runs30d) },
              {
                id: "created",
                header: "Created",
                align: "end",
                hideBelow: "lg",
                cell: (org) => <Timestamp iso={org.createdAt} className="text-muted-foreground" />,
              },
            ]}
          />
        </TabsContent>
      </Tabs>
    </Page>
  );
}

function DiagnosticsTab({
  data,
  loading,
  error,
  onRetry,
}: {
  data: InstanceDiagnostics | undefined;
  loading: boolean;
  error: unknown;
  onRetry: () => void;
}) {
  if (error) {
    return (
      <InlineAlert
        tone="bad"
        title="Could not load instance diagnostics"
        action={
          <Button variant="outline" size="sm" onClick={onRetry}>
            Retry
          </Button>
        }
      >
        {errorMessage(error)}
      </InlineAlert>
    );
  }

  return (
    <>
      <StatStrip
        loading={loading}
        items={[
          {
            label: "Runners online",
            value: data ? `${count(data.runnersOnline)} / ${count(data.runnersTotal)}` : "—",
            sub: "Seen within 60 s",
            tone: data && data.runnersTotal > 0 && data.runnersOnline === 0 ? "warn" : undefined,
          },
          {
            label: "Job queue",
            value: data ? `${count(data.queuedJobs)} queued` : "—",
            sub: data ? `${count(data.runningJobs)} running` : "—",
          },
          {
            label: "Database ping",
            value: data ? formatLatencyMs(data.dbLatencyMs) : "—",
            sub: data ? `${count(data.migrationsApplied)} migrations applied` : "—",
            tone: data && data.dbLatencyMs >= 100 ? "warn" : undefined,
          },
          {
            label: "Open incidents",
            value: data ? count(data.openIncidentsCount) : "—",
            sub: data ? `${count(data.checksCount)} checks · ${count(data.slosCount)} SLOs` : "—",
            tone: data && data.openIncidentsCount > 0 ? "bad" : undefined,
          },
        ]}
      />

      <div className="grid grid-cols-1 gap-4 lg:grid-cols-2">
        <Panel className="p-5">
          <div className="mb-4 flex items-center gap-2">
            <Server className="size-4 text-muted-foreground" aria-hidden />
            <h2 className="type-heading">Instance</h2>
          </div>
          {loading || !data ? (
            <PanelBodySkeleton />
          ) : (
            <KeyValue
              columns={2}
              items={[
                {
                  label: "Version",
                  value: <span className="font-mono">{`v${data.version}`}</span>,
                },
                {
                  label: "Build SHA",
                  value: data.buildSha ? (
                    <span className="font-mono type-meta" title={data.buildSha}>
                      {data.buildSha.slice(0, 12)}
                    </span>
                  ) : (
                    <span className="text-muted-foreground">—</span>
                  ),
                },
                {
                  label: "Database latency",
                  value: <span className="tabular-nums">{formatLatencyMs(data.dbLatencyMs)}</span>,
                },
                {
                  label: "Migrations",
                  value: (
                    <span className="inline-flex flex-wrap items-center gap-1.5 tabular-nums">
                      <span>{`${count(data.migrationsApplied)} applied`}</span>
                      {data.latestMigrationVersion !== null && (
                        <Badge variant="outline" className="font-mono">
                          {`#${data.latestMigrationVersion}`}
                        </Badge>
                      )}
                    </span>
                  ),
                },
              ]}
            />
          )}
        </Panel>

        <Panel className="p-5">
          <div className="mb-4 flex items-center gap-2">
            <Database className="size-4 text-muted-foreground" aria-hidden />
            <h2 className="type-heading">Fleet &amp; Queue</h2>
          </div>
          {loading || !data ? (
            <PanelBodySkeleton />
          ) : (
            <KeyValue
              columns={2}
              items={[
                {
                  label: "Runners",
                  value: (
                    <span className="tabular-nums">
                      {`${count(data.runnersOnline)} online / ${count(data.runnersTotal)} total`}
                    </span>
                  ),
                },
                {
                  label: "Jobs",
                  value: (
                    <span className="tabular-nums">
                      {`${count(data.queuedJobs)} queued · ${count(data.runningJobs)} running`}
                    </span>
                  ),
                },
                {
                  label: "Organizations",
                  value: <span className="tabular-nums">{count(data.orgsCount)}</span>,
                },
                {
                  label: "Projects",
                  value: <span className="tabular-nums">{count(data.projectsCount)}</span>,
                },
                {
                  label: "Checks",
                  value: <span className="tabular-nums">{count(data.checksCount)}</span>,
                },
                {
                  label: "SLOs",
                  value: <span className="tabular-nums">{count(data.slosCount)}</span>,
                },
                {
                  label: "Open incidents",
                  value: (
                    <span
                      className={
                        data.openIncidentsCount > 0 ? "font-medium text-bad-foreground tabular-nums" : "tabular-nums"
                      }
                    >
                      {count(data.openIncidentsCount)}
                    </span>
                  ),
                },
              ]}
            />
          )}
        </Panel>
      </div>

      <Panel className="p-5">
        <div className="mb-4 flex items-center gap-2">
          <ShieldCheck className="size-4 text-muted-foreground" aria-hidden />
          <h2 className="type-heading">Configuration &amp; Security</h2>
        </div>
        {loading || !data ? (
          <PanelBodySkeleton />
        ) : (
          <KeyValue
            columns={2}
            items={[
              {
                label: "Email delivery",
                value: (
                  <StatusBadge
                    status={data.emailEnabled ? "ready" : "off"}
                    label={data.emailEnabled ? "Enabled" : "Off"}
                  />
                ),
              },
              {
                label: "Storage backend",
                value: <Badge variant="secondary">{storageKindLabel(data.storageKind)}</Badge>,
              },
              {
                label: "Server AI",
                value: (
                  <StatusBadge
                    status={data.aiConfigured ? "ready" : "off"}
                    label={data.aiConfigured ? "Configured" : "Not configured"}
                  />
                ),
              },
              {
                label: "Signup mode",
                value: <Badge variant="outline">{data.signupMode === "invite" ? "Invite only" : "Open signup"}</Badge>,
              },
              {
                label: "Egress SSRF policy",
                value: (
                  <div className="flex flex-wrap items-center gap-1.5">
                    <Badge variant={data.allowPrivateEgress ? "outline" : "secondary"}>
                      {data.allowPrivateEgress ? "Private egress allowed" : "Private egress blocked"}
                    </Badge>
                    <Badge variant={data.egressHasCustomPolicy ? "default" : "outline"}>
                      {data.egressHasCustomPolicy ? "Custom rules active" : "Default rules"}
                    </Badge>
                  </div>
                ),
              },
            ]}
          />
        )}
      </Panel>
    </>
  );
}

function PanelBodySkeleton() {
  return (
    <div className="grid gap-x-6 gap-y-3 sm:grid-cols-2">
      {Array.from({ length: 4 }, (_, idx) => (
        <div key={idx} className="flex flex-col gap-1.5">
          <Skeleton className="h-3.5 w-24" />
          <Skeleton className="h-5 w-32" />
        </div>
      ))}
    </div>
  );
}
