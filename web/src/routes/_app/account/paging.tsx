import { createFileRoute } from "@tanstack/react-router";
import { myPagingQuery, myShiftsQuery } from "#/api/queries";
import { PageHeader } from "#/components/app/page";
import { MyOnCall, PagingRules, PhoneNumber, PushBrowsers } from "#/components/app/paging-settings";
import { PageSkeleton } from "#/components/app/skeletons";

export const Route = createFileRoute("/_app/account/paging")({
  loader: ({ context }) =>
    Promise.all([
      context.queryClient.ensureQueryData(myPagingQuery),
      context.queryClient.ensureQueryData(myShiftsQuery),
    ]),
  staticData: { crumb: "Paging" },
  pendingComponent: () => <PageSkeleton template="settings" />,
  component: Paging,
});

function Paging() {
  return (
    <>
      <PageHeader
        title="Paging"
        description="How you are reached when an escalation policy pages you, or a schedule while you are on call, and when you are on call."
      />
      <PagingRules />
      <PushBrowsers />
      <PhoneNumber />
      <MyOnCall />
    </>
  );
}
