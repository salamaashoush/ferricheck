import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { useQuery, useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { toast } from "sonner";
import { z } from "zod";
import { api, unwrap } from "#/api/client";
import { draftQuery, keys, locationsQuery, projectsQuery } from "#/api/queries";
import { CheckForm, defaults } from "#/components/app/check-form";
import { Page, PageHeader } from "#/components/app/page";
import { PageSkeleton } from "#/components/app/skeletons";

export const Route = createFileRoute("/_app/$org/checks/new")({
  validateSearch: z.object({ draft: z.string().optional() }),
  loaderDeps: ({ search }) => ({ draft: search.draft }),
  loader: ({ context, params, deps }) =>
    Promise.all([
      context.queryClient.ensureQueryData(projectsQuery(params.org)),
      context.queryClient.ensureQueryData(locationsQuery(params.org)),
      deps.draft ? context.queryClient.ensureQueryData(draftQuery(params.org, deps.draft)) : null,
    ]),
  staticData: { crumb: "New check" },
  head: () => ({ meta: [{ title: "New check · ferricheck" }] }),
  pendingComponent: () => <PageSkeleton template="form" />,
  component: NewCheck,
});

function NewCheck() {
  const { org } = Route.useParams();
  const { draft: draftId } = Route.useSearch();
  const draft = useQuery({ ...draftQuery(org, draftId ?? ""), enabled: Boolean(draftId) }).data;
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const { data: locations } = useSuspenseQuery(locationsQuery(org));
  // Default to locations that have a runner, so a first check runs at once.
  const online = locations.filter((l) => l.runnersOnline > 0).map((l) => l.id);
  const initial = defaults(draft?.projectId ?? projects[0]?.id ?? "", online.slice(0, 1));
  if (draft?.script) {
    initial.kind = "browser";
    initial.browser.script = draft.script;
    initial.name = draft.goal.slice(0, 80);
    initial.intervalSeconds = 600;
    initial.timeoutMs = 60_000;
  }
  return (
    <Page>
      <PageHeader title="New check" description="Define what to run, where, and when to raise an incident." />
      <CheckForm
        org={org}
        onCancel={() => void navigate({ to: "/$org/checks", params: { org } })}
        initial={initial}
        submitLabel="Create check"
        onSubmit={async (input) => {
          const check = await unwrap(api.POST("/api/v1/orgs/{org}/checks", { params: { path: { org } }, body: input }));
          await queryClient.invalidateQueries({ queryKey: keys.checks(org) });
          toast.success(`${check.name} created; its first run starts now`);
          await navigate({ to: "/$org/checks/$checkId", params: { org, checkId: check.id } });
        }}
      />
    </Page>
  );
}
