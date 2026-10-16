import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { toast } from "sonner";
import { api, unwrap } from "#/api/client";
import { checkQuery, keys, locationsQuery, projectsQuery } from "#/api/queries";
import { CheckForm, fromCheck } from "#/components/app/check-form";
import { Page, PageHeader } from "#/components/app/page";

export const Route = createFileRoute("/_app/$org/checks/$checkId/edit")({
  loader: ({ context, params }) =>
    Promise.all([
      context.queryClient.ensureQueryData(checkQuery(params.org, params.checkId)),
      context.queryClient.ensureQueryData(projectsQuery(params.org)),
      context.queryClient.ensureQueryData(locationsQuery(params.org)),
    ]),
  head: () => ({ meta: [{ title: "Edit check · ferricheck" }] }),
  component: EditCheck,
});

function EditCheck() {
  const { org, checkId } = Route.useParams();
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const { data: check } = useSuspenseQuery(checkQuery(org, checkId));
  return (
    <Page>
      <PageHeader title={`Edit ${check.name}`} description={`Version ${check.version}`} />
      <CheckForm
        org={org}
        initial={fromCheck(check)}
        lockKind
        submitLabel="Save changes"
        onSubmit={async (input) => {
          await unwrap(
            api.PUT("/api/v1/orgs/{org}/checks/{id}", {
              params: { path: { org, id: checkId } },
              body: input,
            }),
          );
          await queryClient.invalidateQueries({ queryKey: keys.checks(org) });
          toast.success("Saved");
          await navigate({ to: "/$org/checks/$checkId", params: { org, checkId } });
        }}
      />
    </Page>
  );
}
