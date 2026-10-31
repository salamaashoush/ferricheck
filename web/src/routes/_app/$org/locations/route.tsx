import { Outlet, createFileRoute } from "@tanstack/react-router";
import { CardGuard } from "#/components/app/settings";

export const Route = createFileRoute("/_app/$org/locations")({
  staticData: { crumb: "Locations", section: "locations" },
  component: Locations,
});

function Locations() {
  return (
    <CardGuard>
      <Outlet />
    </CardGuard>
  );
}
