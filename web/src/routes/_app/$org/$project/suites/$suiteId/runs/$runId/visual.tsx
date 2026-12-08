import { Link, createFileRoute, useNavigate } from "@tanstack/react-router";
import { useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { api, unwrap } from "#/api/client";
import { keys, projectsQuery, suiteRunQuery, visualComparisonsQuery, visualSettingsQuery } from "#/api/queries";
import { ConfirmDialog } from "#/components/app/dialog";
import { PageSkeleton } from "#/components/app/skeletons";
import { Timestamp } from "#/components/app/time";
import { VisualReview } from "#/components/app/visual/review";
import { Button } from "#/components/ui/button";
import { useAction } from "#/hooks/use-action";
import { count } from "#/lib/format";
import { reviewSearch } from "#/lib/search";
import { suiteRunName } from "#/lib/suites";

export const Route = createFileRoute("/_app/$org/$project/suites/$suiteId/runs/$runId/visual")({
  validateSearch: reviewSearch,
  loader: async ({ context, params }) => {
    const [run] = await Promise.all([
      context.queryClient.ensureQueryData(suiteRunQuery(params.org, params.project, params.runId)),
      context.queryClient.ensureQueryData(projectsQuery(params.org)),
      context.queryClient.ensureQueryData(
        visualComparisonsQuery(params.org, params.project, { suiteRun: params.runId }),
      ),
    ]);
    await context.queryClient.ensureQueryData(visualSettingsQuery(params.org, params.project));
    return { crumb: "Visual review", name: suiteRunName(run) };
  },
  pendingComponent: () => <PageSkeleton template="review" />,
  component: SuiteVisualReview,
});

function SuiteVisualReview() {
  const { org, project, suiteId, runId } = Route.useParams();
  const search = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  const queryClient = useQueryClient();
  const { data: run } = useSuspenseQuery(suiteRunQuery(org, project, runId));
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const { data: settings } = useSuspenseQuery(visualSettingsQuery(org, project));
  const branch = run.ci.branch ?? settings.branch;
  const mergeable = settings.baselines === "managed" && branch !== settings.branch;
  const canReview = projects.some((p) => p.id === run.projectId && p.can.includes("visual.review"));
  const merge = useAction(
    () =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/projects/{project}/visual/merge", {
          params: { path: { org, project } },
          body: { branch },
        }),
      ),
    {
      success: (outcome) =>
        `Moved ${count(outcome.added + outcome.replaced)} ${outcome.added + outcome.replaced === 1 ? "baseline" : "baselines"} onto ${outcome.into}`,
      invalidates: [keys.visual(org)],
      onSuccess: () => void queryClient.invalidateQueries({ queryKey: keys.visual(org) }),
    },
  );
  return (
    <VisualReview
      org={org}
      project={project}
      scope={{ suiteRun: runId }}
      title="Visual review"
      meta={[
        <Link
          key="run"
          to="/$org/$project/suites/$suiteId/runs/$runId"
          params={{ org, project, suiteId, runId }}
          className="text-link hover:underline"
        >
          {suiteRunName(run)}
        </Link>,
        run.ci.commit && (
          <span key="commit" className="font-mono type-meta">
            {run.ci.commit.slice(0, 7)}
          </span>
        ),
        <span key="when">
          Started <Timestamp iso={run.createdAt} />
        </span>,
      ]}
      actions={
        mergeable &&
        canReview && (
          <ConfirmDialog
            title={`Merge ${branch}'s baselines into ${settings.branch}?`}
            description={`Every baseline approved on ${branch} replaces ${settings.branch}'s for the same screenshot, and ${branch} is left with none. Do this once the branch is merged.`}
            action="Merge baselines"
            destructive={false}
            onConfirm={() => merge.mutate(undefined)}
          >
            <Button variant="outline" disabled={merge.isPending}>
              Merge into {settings.branch}
            </Button>
          </ConfirmDialog>
        )
      }
      canReview={canReview}
      defaultBranch={settings.branch}
      search={search}
      onSearch={(next) => void navigate({ search: (previous) => ({ ...previous, ...next }), replace: true })}
      emptyDescription="This run took no screenshots. Tests that call toHaveScreenshot show up here, each against its baseline."
    />
  );
}
