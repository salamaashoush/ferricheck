import { createFileRoute, notFound, useNavigate } from "@tanstack/react-router";
import { toast } from "sonner";
import { channelsQuery, membersQuery, orgQuery, schedulesQuery } from "#/api/queries";
import { FormPage } from "#/components/app/form-page";
import { PolicyForm } from "#/components/app/policy-form";
import { PageSkeleton } from "#/components/app/skeletons";

export const Route = createFileRoute("/_app/$org/alerts/escalation/new")({
  staticData: { crumb: "New escalation policy" },
  loader: async ({ context, params }) => {
    const organization = await context.queryClient.ensureQueryData(orgQuery(params.org));
    if (!organization.can.includes("alerts.edit")) throw notFound();
    await Promise.all([
      context.queryClient.ensureQueryData(channelsQuery(params.org)),
      context.queryClient.ensureQueryData(schedulesQuery(params.org)),
      context.queryClient.ensureQueryData(membersQuery(params.org)),
    ]);
  },
  pendingComponent: () => <PageSkeleton template="form" />,
  component: NewPolicy,
});

function NewPolicy() {
  const { org } = Route.useParams();
  const navigate = useNavigate();
  const back = () => void navigate({ to: "/$org/alerts/escalation", params: { org } });
  return (
    <FormPage
      title="New escalation policy"
      description="Who is paged, in what order, until someone acknowledges. Routes send incidents to it."
    >
      <PolicyForm
        org={org}
        onCancel={back}
        onSaved={(policy) => {
          toast.success(`Created ${policy.name}`);
          back();
        }}
      />
    </FormPage>
  );
}
