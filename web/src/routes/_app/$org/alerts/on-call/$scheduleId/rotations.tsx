import { createFileRoute, notFound, useNavigate } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { toast } from "sonner";
import { membersQuery, orgQuery, scheduleQuery } from "#/api/queries";
import { FormPage } from "#/components/app/form-page";
import { ScheduleForm } from "#/components/app/schedule-form";
import { PageSkeleton } from "#/components/app/skeletons";

export const Route = createFileRoute("/_app/$org/alerts/on-call/$scheduleId/rotations")({
  staticData: { crumb: "Rotations" },
  loader: async ({ context, params }) => {
    const organization = await context.queryClient.ensureQueryData(orgQuery(params.org));
    if (!organization.can.includes("alerts.edit")) throw notFound();
    await context.queryClient.ensureQueryData(membersQuery(params.org));
  },
  pendingComponent: () => <PageSkeleton template="form" />,
  component: Rotations,
});

function Rotations() {
  const { org, scheduleId } = Route.useParams();
  const navigate = useNavigate();
  const { data: schedule } = useSuspenseQuery(scheduleQuery(org, scheduleId));
  const back = () => void navigate({ to: "/$org/alerts/on-call/$scheduleId", params: { org, scheduleId } });
  return (
    <FormPage
      title={`Rotations of ${schedule.name}`}
      description="Saving starts the new rotations from now. Shifts already over stay as they were, and overrides are kept."
    >
      <ScheduleForm
        key={schedule.id}
        org={org}
        schedule={schedule}
        onCancel={back}
        onSaved={(saved) => {
          toast.success(`${saved.name} saved`);
          back();
        }}
      />
    </FormPage>
  );
}
