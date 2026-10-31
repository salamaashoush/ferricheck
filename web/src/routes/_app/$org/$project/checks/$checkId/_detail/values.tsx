import { Link, createFileRoute, notFound } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { checkQuery, checkValuesQuery } from "#/api/queries";
import { PanelSkeleton, PanelToolbar, tabTitle } from "#/components/app/detail-tabs";
import { ValuesTable } from "#/components/app/run-values";
import { Timestamp } from "#/components/app/time";

export const Route = createFileRoute("/_app/$org/$project/checks/$checkId/_detail/values")({
  // A check whose definition reads no name has nothing to show here.
  loader: async ({ context, params }) => {
    const check = await context.queryClient.ensureQueryData(checkQuery(params.org, params.project, params.checkId));
    if (check.reads.length === 0) throw notFound();
    await context.queryClient.ensureQueryData(checkValuesQuery(params.org, params.project, params.checkId));
  },
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Values") }] }),
  pendingComponent: () => <PanelSkeleton />,
  component: ValuesTab,
});

function ValuesTab() {
  const { org, project, checkId } = Route.useParams();
  const { data } = useSuspenseQuery(checkValuesQuery(org, project, checkId));
  const changed = data.values.filter((value) => value.changed).length;
  return (
    <>
      <PanelToolbar
        description={
          <>
            What its next run reads{data.environment ? ` in ${data.environment}` : ""}: each name, where its value comes
            from and which version.{" "}
            {data.lastRunAt ? (
              <>
                {changed === 0 ? "The same as" : `${changed} differ from`} its last run,{" "}
                <Timestamp iso={data.lastRunAt} />.
              </>
            ) : (
              "It has not run since values were kept."
            )}{" "}
            <Link to="/$org/$project/variables" params={{ org, project }} className="text-link hover:underline">
              Variables
            </Link>{" "}
            changes them.
          </>
        }
      />
      <ValuesTable
        org={org}
        project={project}
        label="Values the check reads"
        environment={data.environment}
        values={data.values}
        changed={Boolean(data.lastRunAt)}
      />
    </>
  );
}
