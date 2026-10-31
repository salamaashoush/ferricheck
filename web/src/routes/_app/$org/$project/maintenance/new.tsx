import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { useEffect, useState } from "react";
import { toast } from "sonner";
import { checksQuery } from "#/api/queries";
import { FormPage } from "#/components/app/form-page";
import { MaintenanceForm, newWindow } from "#/components/app/maintenance-form";
import { PageSkeleton } from "#/components/app/skeletons";
import { Skeleton } from "#/components/ui/skeleton";
import { localTimeZone } from "#/lib/time-zone";

export const Route = createFileRoute("/_app/$org/$project/maintenance/new")({
  loader: ({ context, params }) => context.queryClient.ensureQueryData(checksQuery(params.org, params.project)),
  staticData: { crumb: "Schedule a window" },
  head: () => ({ meta: [{ title: "Schedule a window · ferricheck" }] }),
  pendingComponent: () => <PageSkeleton template="form" />,
  component: NewWindow,
});

function NewWindow() {
  const { org, project } = Route.useParams();
  const navigate = useNavigate();
  // The server renders without the visitor's time zone; the form starts in it once the browser can say.
  const [zone, setZone] = useState<string>();
  useEffect(() => setZone(localTimeZone()), []);
  const back = () => void navigate({ to: "/$org/$project/maintenance", params: { org, project } });
  return (
    <FormPage
      title="Schedule a window"
      description="During a window checks keep running and recording, but nobody is alerted and the runs are marked."
    >
      {zone ? (
        <MaintenanceForm
          org={org}
          project={project}
          initial={newWindow(zone)}
          onCancel={back}
          onSaved={(window) => {
            toast.success(`Scheduled ${window.name}`);
            back();
          }}
        />
      ) : (
        <Skeleton className="h-96" />
      )}
    </FormPage>
  );
}
