import { createFileRoute } from "@tanstack/react-router";
import { testQuery } from "#/api/queries";
import { PageSkeleton } from "#/components/app/skeletons";
import { testTitle } from "#/components/app/suites";
import { TestPage } from "#/components/app/test-page";
import { inProject } from "#/lib/moved";

export const Route = createFileRoute("/_app/$org/$project/suites/$suiteId/tests/$testId")({
  loader: async ({ context, params, location }) => {
    const test = await inProject(context, location, params, { kind: "test", id: params.testId }, () =>
      context.queryClient.ensureQueryData(testQuery(params.org, params.project, params.testId)),
    );
    return { crumb: testTitle(test.titlePath) };
  },
  pendingComponent: () => <PageSkeleton template="detail" />,
  component: SuiteTest,
});

function SuiteTest() {
  const { org, project, testId } = Route.useParams();
  return <TestPage org={org} project={project} testId={testId} />;
}
