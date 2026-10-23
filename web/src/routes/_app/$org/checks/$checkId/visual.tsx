import { Link, createFileRoute, useNavigate } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { checkQuery, orgQuery, visualComparisonsQuery, visualSettingsQuery } from "#/api/queries";
import { PageSkeleton } from "#/components/app/skeletons";
import { VisualReview, reviewSearch } from "#/components/app/visual/review";

export const Route = createFileRoute("/_app/$org/checks/$checkId/visual")({
  validateSearch: reviewSearch,
  loader: async ({ context, params }) => {
    const [check] = await Promise.all([
      context.queryClient.ensureQueryData(checkQuery(params.org, params.checkId)),
      context.queryClient.ensureQueryData(orgQuery(params.org)),
      context.queryClient.ensureQueryData(visualComparisonsQuery(params.org, { check: params.checkId })),
    ]);
    await context.queryClient.ensureQueryData(visualSettingsQuery(params.org, check.projectId));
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
  const { org, checkId } = Route.useParams();
  const search = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  const { data: check } = useSuspenseQuery(checkQuery(org, checkId));
  const { data: organization } = useSuspenseQuery(orgQuery(org));
  const { data: settings } = useSuspenseQuery(visualSettingsQuery(org, check.projectId));
  const policy =
    check.kind === "browser" ? (check.config as { visual?: { policy?: string } }).visual?.policy : undefined;
  return (
    <VisualReview
      org={org}
      scope={{ check: checkId }}
      title="Visual review"
      meta={[
        <Link key="check" to="/$org/checks/$checkId" params={{ org, checkId }} className="text-link hover:underline">
          {check.name}
        </Link>,
        `Baselines on ${settings.branch}`,
        POLICY[policy ?? "alert"],
      ]}
      canReview={organization.role !== "viewer"}
      defaultBranch={settings.branch}
      search={search}
      onSearch={(next) => void navigate({ search: (previous) => ({ ...previous, ...next }), replace: true })}
      emptyDescription="This check's script takes no screenshots yet. Add await expect(page).toHaveScreenshot() to compare its pages from run to run."
    />
  );
}
