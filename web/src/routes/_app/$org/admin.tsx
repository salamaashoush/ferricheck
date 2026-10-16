import { createFileRoute, notFound } from "@tanstack/react-router";
import { useQuery } from "@tanstack/react-query";
import { api, unwrap } from "#/api/client";
import { Page, PageHeader } from "#/components/app/page";
import { useAction } from "#/hooks/use-action";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Skeleton } from "#/components/ui/skeleton";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "#/components/ui/table";
import { ago, count } from "#/lib/format";

export const Route = createFileRoute("/_app/$org/admin")({
  beforeLoad: ({ context }) => {
    if (!context.me.user.isStaff) throw notFound();
  },
  head: () => ({ meta: [{ title: "Admin · ferricheck" }] }),
  component: Admin,
});

const KEY = ["admin", "organizations"];

function Admin() {
  const orgs = useQuery({ queryKey: KEY, queryFn: () => unwrap(api.GET("/api/v1/admin/organizations")) });
  const setPlan = useAction(
    ({ id, plan }: { id: string; plan: string }) =>
      unwrap(api.PUT("/api/v1/admin/organizations/{id}/plan", { params: { path: { id } }, body: { plan } })),
    { success: "Plan changed", invalidates: [KEY] },
  );
  return (
    <Page>
      <PageHeader title="Admin" description="Every organization on this install. Staff only." />
      {orgs.isPending ? (
        <Skeleton className="h-64" />
      ) : (
        <div className="rounded-lg border">
          <Table>
            <TableHeader>
              <TableRow>
                <TableHead>Organization</TableHead>
                <TableHead>Plan</TableHead>
                <TableHead className="text-right">Members</TableHead>
                <TableHead className="text-right">Checks</TableHead>
                <TableHead className="text-right">Runs, 30 days</TableHead>
                <TableHead className="text-right">Created</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {(orgs.data ?? []).map((org) => (
                <TableRow key={org.id}>
                  <TableCell>
                    <div className="font-medium">{org.name}</div>
                    <div className="text-xs text-muted-foreground">
                      {org.slug}
                      {org.billingStatus && ` · ${org.billingStatus}`}
                    </div>
                  </TableCell>
                  <TableCell>
                    <Select value={org.plan} onValueChange={(plan) => setPlan.mutate({ id: org.id, plan })}>
                      <SelectTrigger size="sm" className="w-32 capitalize">
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        {["free", "team", "enterprise"].map((plan) => (
                          <SelectItem key={plan} value={plan} className="capitalize">
                            {plan}
                          </SelectItem>
                        ))}
                      </SelectContent>
                    </Select>
                  </TableCell>
                  <TableCell className="text-right tabular-nums">{org.members}</TableCell>
                  <TableCell className="text-right tabular-nums">{org.checks}</TableCell>
                  <TableCell className="text-right tabular-nums">{count(org.runs30d)}</TableCell>
                  <TableCell className="text-right text-muted-foreground">{ago(org.createdAt)}</TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        </div>
      )}
    </Page>
  );
}
