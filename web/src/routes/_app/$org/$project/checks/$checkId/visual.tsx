import { Link, createFileRoute, useNavigate } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { checkQuery, projectsQuery, visualComparisonsQuery, visualSettingsQuery } from "#/api/queries";
import { PageSkeleton } from "#/components/app/skeletons";
import { VisualReview, reviewSearch } from "#/components/app/visual/review";

export const Route = createFileRoute("/_app/$org/$project/checks/$checkId/visual")({
  validateSearch: reviewSearch,
  loader: async ({ context, params }) => {
    const [check] = await Promise.all([
      context.queryClient.ensureQueryData(checkQuery(params.org, params.project, params.checkId)),
      context.queryClient.ensureQueryData(projectsQuery(params.org)),
      context.queryClient.ensureQueryData(
        visualComparisonsQuery(params.org, params.project, { check: params.checkId }),
      ),
    ]);
    await context.queryClient.ensureQueryData(visualSettingsQuery(params.org, params.project));
    return { crumb: "Visual review", name: check.name };
  },
  head: ({ loaderData }) => ({ meta: [{ title: `Visual review · ${loaderData?.name ?? "Check"} · ferricheck` }] }),
  pendingComponent: () => <PageSkeleton template="review" />,
  component: CheckVisualReview,
});

const POLICY: Record<string, string> = {
  alert: "A change fails the run",
  record: "Changes are recorded, runs pass",
};

function CheckVisualReview() {
  const { org, project, checkId } = Route.useParams();
  const search = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  const { data: check } = useSuspenseQuery(checkQuery(org, project, checkId));
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const { data: settings } = useSuspenseQuery(visualSettingsQuery(org, project));
  const policy =
    check.kind === "browser" ? (check.config as { visual?: { policy?: string } }).visual?.policy : undefined;
  return (
    <VisualReview
      org={org}
      project={project}
      scope={{ check: checkId }}
      title="Visual review"
      meta={[
        <Link
          key="check"
          to="/$org/$project/checks/$checkId"
          params={{ org, project, checkId }}
          className="text-link hover:underline"
        >
          {check.name}
        </Link>,
        `Baselines on ${settings.branch}`,
        POLICY[policy ?? "alert"],
      ]}
      canReview={projects.some((p) => p.id === check.projectId && p.can.includes("visual.review"))}
      defaultBranch={settings.branch}
      search={search}
      onSearch={(next) => void navigate({ search: (previous) => ({ ...previous, ...next }), replace: true })}
      emptyDescription="This check's script takes no screenshots yet. Add await expect(page).toHaveScreenshot() to compare its pages from run to run."
    />
  );
}
