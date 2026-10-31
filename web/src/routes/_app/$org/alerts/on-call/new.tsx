import { createFileRoute, notFound, useNavigate } from "@tanstack/react-router";
import { toast } from "sonner";
import { membersQuery, orgQuery } from "#/api/queries";
import { FormPage } from "#/components/app/form-page";
import { ScheduleForm } from "#/components/app/schedule-form";
import { PageSkeleton } from "#/components/app/skeletons";

export const Route = createFileRoute("/_app/$org/alerts/on-call/new")({
  staticData: { crumb: "New schedule" },
  loader: async ({ context, params }) => {
    const organization = await context.queryClient.ensureQueryData(orgQuery(params.org));
    if (!organization.can.includes("alerts.edit")) throw notFound();
    await context.queryClient.ensureQueryData(membersQuery(params.org));
  },
  pendingComponent: () => <PageSkeleton template="form" />,
  component: NewSchedule,
});

function NewSchedule() {
  const { org } = Route.useParams();
  const navigate = useNavigate();
  return (
    <FormPage
      title="New schedule"
      description="Who is on call when. Escalation policies page it, reaching whoever is on call then."
    >
      <ScheduleForm
        org={org}
        onCancel={() => void navigate({ to: "/$org/alerts/on-call", params: { org } })}
        onSaved={(schedule) => {
          toast.success(`Created ${schedule.name}`);
          void navigate({ to: "/$org/alerts/on-call/$scheduleId", params: { org, scheduleId: schedule.id } });
        }}
      />
    </FormPage>
  );
}
