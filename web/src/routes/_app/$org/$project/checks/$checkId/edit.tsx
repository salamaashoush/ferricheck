import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { z } from "zod";
import { useQuery, useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { toast } from "sonner";
import { api, unwrap } from "#/api/client";
import { checkQuery, keys, projectLocationsQuery, projectsQuery, runQuery } from "#/api/queries";
import { CheckForm, fromCheck } from "#/components/app/check-form";
import { Page, PageHeader } from "#/components/app/page";
import { PageSkeleton } from "#/components/app/skeletons";
import { KindIcon, kindLabel } from "#/components/app/status";

export const Route = createFileRoute("/_app/$org/$project/checks/$checkId/edit")({
  // A run whose diagnosis carries a repaired script to start from.
  validateSearch: z.object({ repair: z.string().optional() }),
  loaderDeps: ({ search }) => ({ repair: search.repair }),
  loader: async ({ context, params, deps }) => {
    await Promise.all([
      deps.repair ? context.queryClient.ensureQueryData(runQuery(params.org, params.project, deps.repair)) : null,
      context.queryClient.ensureQueryData(checkQuery(params.org, params.project, params.checkId)),
      context.queryClient.ensureQueryData(projectsQuery(params.org)),
      context.queryClient.ensureQueryData(projectLocationsQuery(params.org, params.project)),
    ]);
    return { crumb: "Edit check" };
  },
  head: () => ({ meta: [{ title: "Edit check · ferricheck" }] }),
  pendingComponent: () => <PageSkeleton template="form" />,
  component: EditCheck,
});

function EditCheck() {
  const { org, project, checkId } = Route.useParams();
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const { repair } = Route.useSearch();
  const { data: check } = useSuspenseQuery(checkQuery(org, project, checkId));
  const repaired = useQuery({ ...runQuery(org, project, repair ?? ""), enabled: Boolean(repair) }).data?.diagnosis
    ?.repairedScript;
  return (
    <Page>
      <PageHeader
        title="Edit check"
        meta={[
          <>
            <KindIcon kind={check.kind} className="text-muted-foreground" />
            {kindLabel(check.kind)}
          </>,
          `Version ${check.version}`,
        ]}
      />
      <CheckForm
        org={org}
        project={project}
        initial={fromCheck(check)}
        version={check.version}
        deployKey={check.deployKey}
        proposal={check.kind === "browser" ? (repaired ?? undefined) : undefined}
        onCancel={() => void navigate({ to: "/$org/$project/checks/$checkId", params: { org, project, checkId } })}
        submitLabel="Save changes"
        onSubmit={async (input) => {
          await unwrap(
            api.PUT("/api/v1/orgs/{org}/projects/{project}/checks/{id}", {
              params: { path: { org, project, id: checkId } },
              body: input,
            }),
          );
          await queryClient.invalidateQueries({ queryKey: keys.checks(org) });
          toast.success("Saved");
          await navigate({ to: "/$org/$project/checks/$checkId", params: { org, project, checkId } });
        }}
      />
    </Page>
  );
}
