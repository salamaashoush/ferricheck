import { createFileRoute, notFound, useNavigate } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { MoreHorizontal, Trash2 } from "lucide-react";
import { toast } from "sonner";
import { channelsQuery, escalationPolicyQuery, orgQuery, membersQuery, schedulesQuery } from "#/api/queries";
import { ConfirmDialog } from "#/components/app/dialog";
import { DELETE_POLICY, useDeletePolicy } from "#/components/app/escalation-policies";
import { Page, PageHeader } from "#/components/app/page";
import { PolicyForm } from "#/components/app/policy-form";
import { PageSkeleton } from "#/components/app/skeletons";
import { Button } from "#/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "#/components/ui/dropdown-menu";

export const Route = createFileRoute("/_app/$org/alerts/escalation/$policyId")({
  loader: async ({ context, params }) => {
    const organization = await context.queryClient.ensureQueryData(orgQuery(params.org));
    if (!organization.can.includes("alerts.edit")) throw notFound();
    const [policy] = await Promise.all([
      context.queryClient.ensureQueryData(escalationPolicyQuery(params.org, params.policyId)),
      context.queryClient.ensureQueryData(channelsQuery(params.org)),
      context.queryClient.ensureQueryData(schedulesQuery(params.org)),
      context.queryClient.ensureQueryData(membersQuery(params.org)),
    ]);
    return { crumb: policy.name };
  },
  pendingComponent: () => <PageSkeleton template="form" />,
  component: PolicyEditor,
});

function PolicyEditor() {
  const { org, policyId } = Route.useParams();
  const navigate = useNavigate();
  const { data: policy } = useSuspenseQuery(escalationPolicyQuery(org, policyId));
  const remove = useDeletePolicy(org);
  const [removing, setRemoving] = useState(false);
  const back = () => void navigate({ to: "/$org/alerts/escalation", params: { org } });
  return (
    <Page>
      <PageHeader
        title={policy.name}
        meta={[
          `${policy.steps.length} ${policy.steps.length === 1 ? "step" : "steps"}`,
          policy.repeat > 0 ? `repeats ${policy.repeat === 1 ? "once" : `${policy.repeat} times`}` : null,
          policy.routes > 0
            ? `Used by ${policy.routes} ${policy.routes === 1 ? "route" : "routes"}`
            : "Used by no route",
        ]}
        description="Open incidents keep paging by the policy as it was when they opened; a change applies to the next."
        actions={
          <DropdownMenu>
            <DropdownMenuTrigger asChild>
              <Button variant="outline" size="icon" aria-label={`More actions for ${policy.name}`}>
                <MoreHorizontal />
              </Button>
            </DropdownMenuTrigger>
            <DropdownMenuContent align="end">
              <DropdownMenuItem variant="destructive" onSelect={() => setRemoving(true)}>
                <Trash2 /> Delete…
              </DropdownMenuItem>
            </DropdownMenuContent>
          </DropdownMenu>
        }
      />
      <PolicyForm
        key={policy.id}
        org={org}
        policy={policy}
        onCancel={back}
        onSaved={(saved) => {
          toast.success(`Saved ${saved.name}`);
          back();
        }}
      />
      <ConfirmDialog
        open={removing}
        onOpenChange={setRemoving}
        title={`Delete ${policy.name}?`}
        description={DELETE_POLICY}
        action="Delete policy"
        onConfirm={async () => {
          await remove.mutateAsync(policy.id);
          back();
        }}
      />
    </Page>
  );
}
