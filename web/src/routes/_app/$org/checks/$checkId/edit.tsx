import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { z } from "zod";
import { useQuery, useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { toast } from "sonner";
import { api, unwrap } from "#/api/client";
import { checkQuery, keys, locationsQuery, projectsQuery, runQuery } from "#/api/queries";
import { CheckForm, fromCheck } from "#/components/app/check-form";
import { InlineAlert } from "#/components/app/inline-alert";
import { Page, PageHeader } from "#/components/app/page";
import { PageSkeleton } from "#/components/app/skeletons";

export const Route = createFileRoute("/_app/$org/checks/$checkId/edit")({
  // A run whose diagnosis carries a repaired script to start from.
  validateSearch: z.object({ repair: z.string().optional() }),
  loaderDeps: ({ search }) => ({ repair: search.repair }),
  loader: async ({ context, params, deps }) => {
    await Promise.all([
      deps.repair ? context.queryClient.ensureQueryData(runQuery(params.org, deps.repair)) : null,
      context.queryClient.ensureQueryData(checkQuery(params.org, params.checkId)),
      context.queryClient.ensureQueryData(projectsQuery(params.org)),
      context.queryClient.ensureQueryData(locationsQuery(params.org)),
    ]);
    return { crumb: "Edit" };
  },
  head: () => ({ meta: [{ title: "Edit check · ferricheck" }] }),
  pendingComponent: () => <PageSkeleton template="form" />,
  component: EditCheck,
});

function EditCheck() {
  const { org, checkId } = Route.useParams();
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const { repair } = Route.useSearch();
  const { data: check } = useSuspenseQuery(checkQuery(org, checkId));
  const repaired = useQuery({ ...runQuery(org, repair ?? ""), enabled: Boolean(repair) }).data?.diagnosis
    ?.repairedScript;
  const initial = fromCheck(check);
  if (repaired && initial.kind === "browser") initial.browser.script = repaired;
  return (
    <Page>
      <PageHeader title={`Edit ${check.name}`} meta={[`Version ${check.version}`]} />
      {repaired && (
        <InlineAlert tone="info" title="Showing the AI's repair" className="mb-6">
          The script below is not what is saved. Try it, then save to apply it.
        </InlineAlert>
      )}
      <CheckForm
        org={org}
        initial={initial}
        onCancel={() => void navigate({ to: "/$org/checks/$checkId", params: { org, checkId } })}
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
