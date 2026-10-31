import { createFileRoute } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { checkQuery } from "#/api/queries";
import { CheckHistory } from "#/components/app/check-history";
import { PanelSkeleton, PanelToolbar, tabTitle } from "#/components/app/detail-tabs";

export const Route = createFileRoute("/_app/$org/$project/checks/$checkId/_detail/history")({
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Check", "History") }] }),
  pendingComponent: () => <PanelSkeleton shape="panel" />,
  component: HistoryTab,
});

function HistoryTab() {
  const { org, project, checkId } = Route.useParams();
  const { data: check } = useSuspenseQuery(checkQuery(org, project, checkId));
  return (
    <>
      <PanelToolbar description="Every saved definition, newest first. Compare one with the current definition, or restore it." />
      <CheckHistory org={org} check={check} />
    </>
  );
}
