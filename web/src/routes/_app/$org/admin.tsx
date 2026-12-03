import { createFileRoute, notFound } from "@tanstack/react-router";
import { useQuery } from "@tanstack/react-query";
import { Building2 } from "lucide-react";
import { api, unwrap, loadEvery } from "#/api/client";
import type { Schemas } from "#/api/client";
import { DataTable, Truncate } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { Page, PageHeader } from "#/components/app/page";
import { PageSkeleton } from "#/components/app/skeletons";
import { statusLabel } from "#/components/app/status";
import { Timestamp } from "#/components/app/time";
import { useAction } from "#/hooks/use-action";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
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

const KEY = ["admin", "organizations"];
const PLANS: Schemas["Plan"][] = ["free", "pro", "team", "enterprise"];

function Admin() {
  const meta = useServerMeta();
  const orgs = useQuery({
    queryKey: KEY,
    queryFn: () =>
      loadEvery((before) => api.GET("/api/v1/admin/organizations", { params: { query: { before, limit: 200 } } })),
  });
  const setPlan = useAction(
    ({ id, plan }: { id: string; plan: Schemas["Plan"] }) =>
      unwrap(api.PUT("/api/v1/admin/organizations/{id}/plan", { params: { path: { id } }, body: { plan } })),
    {
      success: (_, { plan }) => (plan === "free" ? "Assignment removed" : `${statusLabel(plan)} assigned`),
      invalidates: [KEY],
    },
  );
  return (
    <Page>
      <PageHeader
        title="Admin"
        description={
          meta.plans
            ? "Every organization on this install. Staff only. Choosing a plan assigns it whatever the organization's subscription says; Free removes the assignment, and the plan follows the subscription again."
            : "Every organization on this install. Staff only."
        }
      />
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
    </Page>
  );
}
