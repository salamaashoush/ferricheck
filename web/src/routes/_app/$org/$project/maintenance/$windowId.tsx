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

export const Route = createFileRoute("/_app/$org/$project/maintenance/$windowId")({
  loader: async ({ context, params }) => {
    const [window] = await Promise.all([
      context.queryClient.ensureQueryData(maintenanceWindowQuery(params.org, params.project, params.windowId)),
      context.queryClient.ensureQueryData(checksQuery(params.org, params.project)),
    ]);
    return { crumb: window.name };
  },
  head: ({ loaderData }) => ({ meta: [{ title: `${loaderData?.crumb ?? "Maintenance window"} · ferricheck` }] }),
  pendingComponent: () => <PageSkeleton template="form" />,
  component: WindowEditor,
});

function WindowEditor() {
  const { org, project, windowId } = Route.useParams();
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const { data: window } = useSuspenseQuery(maintenanceWindowQuery(org, project, windowId));
  const back = () => void navigate({ to: "/$org/$project/maintenance", params: { org, project } });
  const remove = useAction(
    () =>
      unwrap(
        api.DELETE("/api/v1/orgs/{org}/projects/{project}/maintenance/{id}", {
          params: { path: { org, project, id: windowId } },
        }),
      ),
    {
      success: `Removed ${window.name}`,
      onSuccess: async () => {
        await navigate({ to: "/$org/$project/maintenance", params: { org, project } });
        queryClient.removeQueries({ queryKey: maintenanceWindowQuery(org, project, windowId).queryKey });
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
        project={project}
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
