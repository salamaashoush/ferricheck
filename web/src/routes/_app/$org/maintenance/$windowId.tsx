import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { Trash2 } from "lucide-react";
import { toast } from "sonner";
import { api, unwrap } from "#/api/client";
import { checksQuery, keys, maintenanceWindowQuery } from "#/api/queries";
import { ConfirmDialog } from "#/components/app/dialog";
import { MaintenanceForm, WindowStatus, describeWhen, fromWindow } from "#/components/app/maintenance-form";
import { Page, PageHeader } from "#/components/app/page";
import { PageSkeleton } from "#/components/app/skeletons";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";

export const Route = createFileRoute("/_app/$org/maintenance/$windowId")({
  loader: async ({ context, params }) => {
    const [window] = await Promise.all([
      context.queryClient.ensureQueryData(maintenanceWindowQuery(params.org, params.windowId)),
      context.queryClient.ensureQueryData(checksQuery(params.org)),
    ]);
    return { crumb: window.name };
  },
  head: ({ loaderData }) => ({ meta: [{ title: `${loaderData?.crumb ?? "Maintenance window"} · ferricheck` }] }),
  pendingComponent: () => <PageSkeleton template="form" />,
  component: WindowEditor,
});

function WindowEditor() {
  const { org, windowId } = Route.useParams();
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const { data: window } = useSuspenseQuery(maintenanceWindowQuery(org, windowId));
  const back = () => void navigate({ to: "/$org/maintenance", params: { org } });
  const remove = useAction(
    () => unwrap(api.DELETE("/api/v1/orgs/{org}/maintenance/{id}", { params: { path: { org, id: windowId } } })),
    {
      success: `Removed ${window.name}`,
      onSuccess: async () => {
        await navigate({ to: "/$org/maintenance", params: { org } });
        queryClient.removeQueries({ queryKey: maintenanceWindowQuery(org, windowId).queryKey });
        await queryClient.invalidateQueries({ queryKey: [...keys.org(org), "maintenance"] });
      },
    },
  );
  return (
    <Page size="narrow">
      <PageHeader
        title={window.name}
        meta={[<WindowStatus key="status" window={window} />, describeWhen(window)]}
        actions={
          <ConfirmDialog
            title={`Remove ${window.name}?`}
            description="Alerts resume for these checks at once if the window is active."
            action="Remove window"
            onConfirm={() => remove.mutate(undefined)}
          >
            <Button variant="outline" disabled={remove.isPending}>
              <Trash2 /> Remove window
            </Button>
          </ConfirmDialog>
        }
      />
      <MaintenanceForm
        org={org}
        window={window}
        initial={fromWindow(window)}
        onCancel={back}
        onSaved={(saved) => {
          toast.success(`Saved ${saved.name}`);
          back();
        }}
      />
    </Page>
  );
}
