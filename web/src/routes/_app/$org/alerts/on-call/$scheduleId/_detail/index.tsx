import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { scheduleQuery, shiftsQuery } from "#/api/queries";
import { PanelSkeleton } from "#/components/app/detail-tabs";
import { ShiftTimeline } from "#/components/app/schedule-page";
import { shiftSpan, shiftsSearch } from "#/lib/search";

export const Route = createFileRoute("/_app/$org/alerts/on-call/$scheduleId/_detail/")({
  validateSearch: shiftsSearch,
  loaderDeps: ({ search }) => ({ from: search.from }),
  loader: async ({ context, params, deps }) => {
    const schedule = await context.queryClient.ensureQueryData(scheduleQuery(params.org, params.scheduleId));
    const span = shiftSpan(schedule.timeZone, deps.from);
    await context.queryClient.ensureQueryData(shiftsQuery(params.org, params.scheduleId, span.from, span.to));
  },
  pendingComponent: () => <PanelSkeleton shape="panel" />,
  component: Shifts,
});

function Shifts() {
  const { org, scheduleId } = Route.useParams();
  const navigate = useNavigate({ from: Route.fullPath });
  return (
    <ShiftTimeline
      org={org}
      scheduleId={scheduleId}
      search={Route.useSearch()}
      onSearch={(patch) => void navigate({ search: (prev) => ({ ...prev, ...patch }), replace: true })}
    />
  );
}
